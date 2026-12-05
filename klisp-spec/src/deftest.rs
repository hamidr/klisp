use std::collections::BTreeMap;
use std::sync::Arc;

use klisp::{
    BoundaryType, CallError, ChainLimits, Command, CommandSig, CommandType, CompiledFn,
    DEFAULT_FUEL, Dialect, IoCache, Journal, Module, SourceLimits, StepResult, Syntax, SyntaxKind,
    Value, declare_module, parse_form, scan_balanced_form,
};

use crate::literal::{expected_value, symbol_name, text_literal};
use crate::{Failure, FailureKind, TestOutcome, TestReport};

const SPEC_PRELUDE: &str = include_str!("../prelude/spec.klisp");
const RUNNER_NAMESPACE: &str = "spec/";
const DEFTEST_MARKER: &str = "spec/deftest";
const REFUSED_MODULE: &str = "refused?";
const MAX_SPEC_STEPS: usize = 65_536;

pub(crate) fn spec_dialect(host: &Dialect) -> Dialect {
    let text = CommandType::Scalar(BoundaryType::Text);
    host.clone()
        .prelude(SPEC_PRELUDE)
        .command(CommandSig::new(DEFTEST_MARKER, vec![], CommandType::unit()))
        .command(CommandSig::new(
            "spec/enter",
            vec![text],
            CommandType::unit(),
        ))
        .command(CommandSig::new("spec/leave", vec![], CommandType::unit()))
        .command(CommandSig::new(
            "spec/is",
            vec![CommandType::any_record()],
            CommandType::unit(),
        ))
        .command(CommandSig::new(
            "spec/is=",
            vec![CommandType::any_record()],
            CommandType::unit(),
        ))
        .command(CommandSig::new(
            "spec/signature?",
            vec![CommandType::any_record()],
            CommandType::unit(),
        ))
        .command(CommandSig::new(
            "spec/refused?",
            vec![CommandType::any_record()],
            CommandType::unit(),
        ))
}

pub(crate) fn run_deftests(dialect: &Dialect, module: &Module, source: &str) -> Vec<TestReport> {
    let forms = top_level_forms(source, dialect.source_limits());
    let spec = Spec { dialect, module };
    let deftests: BTreeMap<&str, &CompiledFn> = module
        .functions()
        .iter()
        .filter(|(_, function)| is_deftest_function(function))
        .map(|(name, function)| (name.as_str(), function))
        .collect();
    let mut reports = written_deftests(spec, &forms, &deftests);
    reports.extend(macro_deftests(&forms, &deftests, &reports));
    reports.sort_by_key(|report| report.line);
    reports
}

#[derive(Clone, Copy)]
struct Spec<'a> {
    dialect: &'a Dialect,
    module: &'a Module,
}

fn written_deftests(
    spec: Spec<'_>,
    forms: &[(Syntax, u32)],
    deftests: &BTreeMap<&str, &CompiledFn>,
) -> Vec<TestReport> {
    forms
        .iter()
        .filter_map(|(form, line)| Some((deftest_name(form)?, *line)))
        .map(|(name, line)| {
            let outcome = match deftests.get(name.as_str()) {
                Some(function) => DeftestRun::new(spec, &name, line).run(function),
                None => error_outcome(
                    &name,
                    line,
                    format!("`(deftest {name} ...)` compiled to no deftest function"),
                ),
            };
            TestReport {
                name,
                line,
                outcome,
            }
        })
        .collect()
}

fn macro_deftests(
    forms: &[(Syntax, u32)],
    deftests: &BTreeMap<&str, &CompiledFn>,
    written: &[TestReport],
) -> Vec<TestReport> {
    deftests
        .keys()
        .filter(|name| !written.iter().any(|report| report.name == **name))
        .map(|name| {
            let line = forms
                .iter()
                .find(|(form, _)| mentions(form, name))
                .map_or(1, |(_, line)| *line);
            TestReport {
                name: (*name).to_string(),
                line,
                outcome: error_outcome(
                    name,
                    line,
                    format!(
                        "deftest `{name}` was produced by a macro; write `deftest` at the top level of the spec file"
                    ),
                ),
            }
        })
        .collect()
}

fn error_outcome(name: &str, line: u32, message: String) -> TestOutcome {
    TestOutcome::Failed(vec![Failure {
        assertion: format!("(deftest {name})"),
        path: Vec::new(),
        line,
        kind: FailureKind::Error(message),
    }])
}

fn is_deftest_function(function: &CompiledFn) -> bool {
    function
        .expanded()
        .contains(&format!("(! ({DEFTEST_MARKER}))"))
}

fn mentions(form: &Syntax, name: &str) -> bool {
    match &form.kind {
        SyntaxKind::Symbol(symbol) => symbol.as_ref() == name,
        SyntaxKind::List(items) | SyntaxKind::Vector(items) | SyntaxKind::Set(items) => {
            items.iter().any(|item| mentions(item, name))
        }
        SyntaxKind::Map(entries) => entries
            .iter()
            .any(|(key, value)| mentions(key, name) || mentions(value, name)),
        SyntaxKind::Quote(inner) => mentions(inner, name),
        _ => false,
    }
}

fn top_level_forms(source: &str, limits: SourceLimits) -> Vec<(Syntax, u32)> {
    let mut forms = Vec::new();
    let mut offset = 0;
    let mut lines_before = 0u32;
    while let Ok(len) = scan_balanced_form(&source[offset..], limits) {
        let text = &source[offset..offset + len];
        if let Ok(form) = parse_form(text, limits) {
            let line = lines_before.saturating_add(form.pos.line);
            forms.push((form, line));
        }
        let newlines = u32::try_from(text.matches('\n').count()).unwrap_or(u32::MAX);
        lines_before = lines_before.saturating_add(newlines);
        offset += len;
    }
    forms
}

fn deftest_name(form: &Syntax) -> Option<String> {
    let SyntaxKind::List(items) = &form.kind else {
        return None;
    };
    match items.as_slice() {
        [head, name, ..] => match (&head.kind, &name.kind) {
            (SyntaxKind::Symbol(head), SyntaxKind::Symbol(name)) if head.as_ref() == "deftest" => {
                Some(name.to_string())
            }
            _ => None,
        },
        _ => None,
    }
}

struct Stop {
    message: String,
    line: Option<u32>,
}

impl Stop {
    fn message(message: String) -> Self {
        Stop {
            message,
            line: None,
        }
    }
}

struct DeftestRun<'a> {
    spec: Spec<'a>,
    name: &'a str,
    line: u32,
    path: Vec<String>,
    failures: Vec<Failure>,
}

impl<'a> DeftestRun<'a> {
    fn new(spec: Spec<'a>, name: &'a str, line: u32) -> Self {
        DeftestRun {
            spec,
            name,
            line,
            path: Vec::new(),
            failures: Vec::new(),
        }
    }

    fn run(mut self, function: &CompiledFn) -> TestOutcome {
        if let Err(stop) = self.drive(function) {
            self.failures.push(Failure {
                assertion: format!("(deftest {})", self.name),
                path: self.path.clone(),
                line: stop.line.unwrap_or(self.line),
                kind: FailureKind::Error(stop.message),
            });
        }
        if self.failures.is_empty() {
            TestOutcome::Passed
        } else {
            TestOutcome::Failed(self.failures)
        }
    }

    fn drive(&mut self, function: &CompiledFn) -> Result<(), Stop> {
        let limits = ChainLimits::unbounded(DEFAULT_FUEL).with_max_steps(MAX_SPEC_STEPS);
        let mut journal = Journal::new();
        let mut cache = IoCache::new();
        let mut fuel_spent = 0;
        loop {
            let step = function.step_cached(
                &[],
                &journal,
                &mut cache,
                &limits.with_fuel_spent(fuel_spent),
            );
            fuel_spent = fuel_spent.saturating_add(step.fuel_used);
            match step.result.map_err(call_stop)? {
                StepResult::Done(_) => return Ok(()),
                StepResult::Command { command, .. } => {
                    self.answer(&command).map_err(Stop::message)?;
                    journal.push(command.name, command.args, Value::Unit);
                }
                #[cfg(feature = "pipe")]
                StepResult::Pipe { terminal, .. } => {
                    return Err(Stop::message(format!(
                        "no runner answers the pipe `{}`",
                        terminal.to_journal_command().name
                    )));
                }
            }
        }
    }

    fn answer(&mut self, command: &Command) -> Result<(), String> {
        match (
            command.name.strip_prefix(RUNNER_NAMESPACE),
            command.args.as_slice(),
        ) {
            (Some("deftest"), []) => {}
            (Some("enter"), [Value::Text(label)]) => self.path.push(label.to_string()),
            (Some("leave"), []) => {
                self.path.pop();
            }
            (Some("is"), [Value::Record(fields)]) => self.check_true(fields)?,
            (Some("is="), [Value::Record(fields)]) => self.check_equal(fields)?,
            (Some("signature?"), [Value::Record(fields)]) => self.check_signature(fields)?,
            (Some("refused?"), [Value::Record(fields)]) => self.check_refused(fields)?,
            _ => return Err(format!("no runner answers the command `{}`", command.name)),
        }
        Ok(())
    }

    fn check_signature(&mut self, fields: &BTreeMap<Arc<str>, Value>) -> Result<(), String> {
        let expected_text = text_field(fields, "expected")?;
        let name_text = text_field(fields, "name")?;
        let assertion = format!("(signature? {expected_text} {name_text})");
        let line = line_field(fields)?;
        let failure = match (text_literal(expected_text), symbol_name(name_text)) {
            (Err(reason), _) | (_, Err(reason)) => Some(FailureKind::NotLiteral(reason)),
            (Ok(expected), Ok(name)) => self.signature_failure(expected.trim(), name),
        };
        if let Some(kind) = failure {
            self.fail(assertion, line, kind);
        }
        Ok(())
    }

    fn signature_failure(&self, expected: &str, name: &str) -> Option<FailureKind> {
        let Some(function) = self.spec.module.get(name) else {
            return Some(FailureKind::UnknownFunction(name.to_string()));
        };
        let actual = function.signature().to_string();
        (actual != expected).then(|| FailureKind::Mismatch {
            expected: Value::text(expected).to_string(),
            actual: Value::text(&actual).to_string(),
        })
    }

    fn check_refused(&mut self, fields: &BTreeMap<Arc<str>, Value>) -> Result<(), String> {
        let expected_text = text_field(fields, "expected")?;
        let source_text = text_field(fields, "source")?;
        let assertion = format!("(refused? {expected_text} {source_text})");
        let line = line_field(fields)?;
        let failure = match (diagnostic_text(expected_text), text_literal(source_text)) {
            (Err(reason), _) | (_, Err(reason)) => Some(FailureKind::NotLiteral(reason)),
            (Ok(expected), Ok(source)) => self.refusal_failure(&expected, &source),
        };
        if let Some(kind) = failure {
            self.fail(assertion, line, kind);
        }
        Ok(())
    }

    fn refusal_failure(&self, expected: &str, source: &str) -> Option<FailureKind> {
        match declare_module(self.spec.dialect, REFUSED_MODULE, source) {
            Ok(_) => Some(FailureKind::Declared {
                expected: expected.to_string(),
            }),
            Err(diagnostic) if diagnostic.message.contains(expected) => None,
            Err(diagnostic) => Some(FailureKind::Mismatch {
                expected: Value::text(expected).to_string(),
                actual: Value::text(&diagnostic.message).to_string(),
            }),
        }
    }

    fn check_true(&mut self, fields: &BTreeMap<Arc<str>, Value>) -> Result<(), String> {
        let actual = field(fields, "actual")?;
        if *actual != Value::Bool(true) {
            self.fail(
                format!("(is {})", text_field(fields, "form")?),
                line_field(fields)?,
                FailureKind::Mismatch {
                    expected: Value::Bool(true).to_string(),
                    actual: actual.to_string(),
                },
            );
        }
        Ok(())
    }

    fn check_equal(&mut self, fields: &BTreeMap<Arc<str>, Value>) -> Result<(), String> {
        let expected_text = text_field(fields, "expected")?;
        let assertion = format!("(is (= {expected_text} {}))", text_field(fields, "form")?);
        let line = line_field(fields)?;
        let actual = field(fields, "actual")?;
        match expected_value(expected_text) {
            Err(reason) => self.fail(assertion, line, FailureKind::NotLiteral(reason)),
            Ok(expected) if expected != *actual => self.fail(
                assertion,
                line,
                FailureKind::Mismatch {
                    expected: expected.to_string(),
                    actual: actual.to_string(),
                },
            ),
            Ok(_) => {}
        }
        Ok(())
    }

    fn fail(&mut self, assertion: String, line: u32, kind: FailureKind) {
        self.failures.push(Failure {
            assertion,
            path: self.path.clone(),
            line,
            kind,
        });
    }
}

fn call_stop(error: CallError) -> Stop {
    match error {
        CallError::Body { reason, pos } => Stop {
            message: reason,
            line: Some(pos.line),
        },
        other => Stop::message(format!("{other:?}")),
    }
}

fn diagnostic_text(text: &str) -> Result<String, String> {
    let expected = text_literal(text)?;
    if expected.trim().is_empty() {
        return Err(
            "the expected diagnostic text is empty and would match any refusal".to_string(),
        );
    }
    Ok(expected)
}

fn field<'v>(fields: &'v BTreeMap<Arc<str>, Value>, name: &str) -> Result<&'v Value, String> {
    fields
        .get(name)
        .ok_or_else(|| format!("assertion record lacks `:{name}`"))
}

fn text_field<'v>(fields: &'v BTreeMap<Arc<str>, Value>, name: &str) -> Result<&'v str, String> {
    match field(fields, name)? {
        Value::Text(text) => Ok(text),
        other => Err(format!("assertion field `:{name}` is not text: {other}")),
    }
}

fn line_field(fields: &BTreeMap<Arc<str>, Value>) -> Result<u32, String> {
    match field(fields, "line")? {
        Value::Int(line) => {
            u32::try_from(*line).map_err(|_| format!("line {line} is out of range"))
        }
        other => Err(format!("assertion field `:line` is not an int: {other}")),
    }
}
