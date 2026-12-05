use std::collections::BTreeMap;
use std::sync::Arc;

use klisp::{
    BoundaryType, CallError, ChainLimits, Command, CommandSig, CommandType, CompiledFn,
    DEFAULT_FUEL, Dialect, IoCache, Journal, Module, SourceLimits, StepResult, Syntax, SyntaxKind,
    Value, parse_form, scan_balanced_form,
};

use crate::literal::expected_value;
use crate::{Failure, FailureKind, TestOutcome, TestReport};

const SPEC_PRELUDE: &str = include_str!("../prelude/spec.klisp");
const RUNNER_NAMESPACE: &str = "spec/";
const MAX_SPEC_STEPS: usize = 65_536;

pub(crate) fn spec_dialect(host: &Dialect) -> Dialect {
    let text = CommandType::Scalar(BoundaryType::Text);
    host.clone()
        .prelude(SPEC_PRELUDE)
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
}

pub(crate) fn run_deftests(module: &Module, source: &str, limits: SourceLimits) -> Vec<TestReport> {
    deftest_sites(source, limits)
        .into_iter()
        .filter_map(|(name, line)| {
            let function = module.get(&name)?;
            let outcome = DeftestRun::new(&name, line).run(function);
            Some(TestReport {
                name,
                line,
                outcome,
            })
        })
        .collect()
}

fn deftest_sites(source: &str, limits: SourceLimits) -> Vec<(String, u32)> {
    let mut sites = Vec::new();
    let mut offset = 0;
    let mut lines_before = 0u32;
    while let Ok(len) = scan_balanced_form(&source[offset..], limits) {
        let text = &source[offset..offset + len];
        if let Ok(form) = parse_form(text, limits)
            && let Some(name) = deftest_name(&form)
        {
            sites.push((name, lines_before.saturating_add(form.pos.line)));
        }
        let newlines = u32::try_from(text.matches('\n').count()).unwrap_or(u32::MAX);
        lines_before = lines_before.saturating_add(newlines);
        offset += len;
    }
    sites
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
    name: &'a str,
    line: u32,
    path: Vec<String>,
    failures: Vec<Failure>,
}

impl<'a> DeftestRun<'a> {
    fn new(name: &'a str, line: u32) -> Self {
        DeftestRun {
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
            (Some("enter"), [Value::Text(label)]) => self.path.push(label.to_string()),
            (Some("leave"), []) => {
                self.path.pop();
            }
            (Some("is"), [Value::Record(fields)]) => self.check_true(fields)?,
            (Some("is="), [Value::Record(fields)]) => self.check_equal(fields)?,
            _ => return Err(format!("no runner answers the command `{}`", command.name)),
        }
        Ok(())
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
