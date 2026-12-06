use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use klisp::{
    BoundaryType, CallError, Command, CommandSig, CommandType, CompiledFn, Dialect, IoCache,
    Journal, StepResult, Syntax, SyntaxKind, Value, declare_module,
};

use crate::closure::{Closure, collect_symbols, top_level_forms};
use crate::literal::{expected_value, symbol_name, text_literal};
use crate::meter::{Exhausted, Grant, Halt, Meter, Owner};
use crate::placement::{DirectStubs, Placement, deftest_parts, misplaced_forms};
use crate::reserved::prelude_names;
use crate::script::{Answer, Script};
use crate::stubs::{Lift, StubFrame, stub_for};
use crate::{Failure, FailureKind, FileFailure, Limit, OUT_OF_FUEL, TestOutcome, TestReport};

pub(crate) const SPEC_PRELUDE: &str = include_str!("../prelude/spec.klisp");
const NOT_RUN: &str =
    "not run: the spec file or a fixture it includes writes a name reserved by the spec runner";
pub(crate) const RUNNER_NAMESPACE: &str = "spec/";
const DEFTEST_MARKER: &str = "spec/deftest";
const REFUSED_MODULE: &str = "refused?";
const ASSERTIONS: [&str; 6] = [
    "is",
    "is=",
    "signature?",
    "refused?",
    "runtime-error?",
    "fails?",
];
const LIFTED_COMMAND: &str = "spec/lifted";
const LIFTED_NAME: &str = "spec-lifted";
const RECORD_COMMANDS: [&str; 7] = [
    "spec/signature?",
    "spec/refused?",
    "spec/runtime-error?",
    "spec/fails?",
    "spec/with-commands",
    "spec/with-stubs",
    "spec/with-fuel",
];

pub(crate) fn spec_dialect(host: &Dialect) -> Dialect {
    let text = CommandType::Scalar(BoundaryType::Text);
    let int = CommandType::Scalar(BoundaryType::Int);
    let is_rec = CommandType::record(BTreeMap::from([
        ("form".to_string(), text.clone()),
        ("line".to_string(), int.clone()),
        ("actual".to_string(), CommandType::Any),
    ]));
    let is_eq_rec = CommandType::record(BTreeMap::from([
        ("expected".to_string(), text.clone()),
        ("line".to_string(), int),
        ("form".to_string(), text.clone()),
        ("actual".to_string(), CommandType::Any),
    ]));
    let lifted_rec = CommandType::record(BTreeMap::from([("value".to_string(), CommandType::Any)]));
    let dialect = host
        .clone()
        .prelude(SPEC_PRELUDE)
        .reserve_names(prelude_names(SPEC_PRELUDE))
        .command(CommandSig::new(DEFTEST_MARKER, vec![], CommandType::unit()))
        .command(CommandSig::new(
            "spec/enter",
            vec![text],
            CommandType::unit(),
        ))
        .command(CommandSig::new("spec/leave", vec![], CommandType::unit()))
        .command(CommandSig::new(
            "spec/is",
            vec![is_rec],
            CommandType::unit(),
        ))
        .command(CommandSig::new(
            "spec/is=",
            vec![is_eq_rec],
            CommandType::unit(),
        ))
        .command(CommandSig::new(
            LIFTED_COMMAND,
            vec![lifted_rec],
            CommandType::unit(),
        ))
        .command(CommandSig::new(
            "spec/end-commands",
            vec![],
            CommandType::unit(),
        ))
        .command(CommandSig::new(
            "spec/left-commands",
            vec![],
            CommandType::unit(),
        ))
        .command(CommandSig::new(
            "spec/end-stubs",
            vec![],
            CommandType::unit(),
        ))
        .command(CommandSig::new(
            "spec/end-fuel",
            vec![],
            CommandType::unit(),
        ));
    RECORD_COMMANDS.into_iter().fold(dialect, |dialect, name| {
        dialect.command(CommandSig::new(
            name,
            vec![CommandType::any_record()],
            CommandType::unit(),
        ))
    })
}

pub(crate) struct PreparedSpec {
    dialect: Dialect,
    name: String,
    functions: BTreeMap<String, Arc<CompiledFn>>,
    source: String,
    taken: BTreeSet<Arc<str>>,
    direct_stubs: DirectStubs,
}

impl PreparedSpec {
    fn as_spec(&self) -> Spec<'_> {
        Spec {
            dialect: &self.dialect,
            name: &self.name,
            functions: &self.functions,
            source: &self.source,
            taken: &self.taken,
            direct_stubs: &self.direct_stubs,
        }
    }
}

pub(crate) enum PreparedTest {
    Immediate(TestReport),
    Pending {
        spec: Arc<PreparedSpec>,
        name: String,
        line: u32,
        function: Arc<CompiledFn>,
    },
}

impl PreparedTest {
    pub(crate) fn name(&self) -> &str {
        match self {
            PreparedTest::Immediate(report) => &report.name,
            PreparedTest::Pending { name, .. } => name,
        }
    }

    pub(crate) fn line(&self) -> u32 {
        match self {
            PreparedTest::Immediate(report) => report.line,
            PreparedTest::Pending { line, .. } => *line,
        }
    }

    pub(crate) fn run(self) -> TestReport {
        match self {
            PreparedTest::Immediate(report) => report,
            PreparedTest::Pending {
                spec,
                name,
                line,
                function,
            } => {
                let outcome = DeftestRun::new(spec.as_spec(), &name, line).run(&function);
                TestReport {
                    name,
                    line,
                    outcome,
                }
            }
        }
    }
}

pub(crate) fn prepare_deftests(
    dialect: &Dialect,
    name: &str,
    functions: BTreeMap<String, Arc<CompiledFn>>,
    source: &str,
    closure: &Closure,
) -> (Vec<PreparedTest>, Vec<FileFailure>) {
    let taken = taken_names(dialect, closure);
    let Placement {
        deftests: mut misplaced,
        outside,
        direct_stubs,
        reserved_written,
    } = misplaced_forms(closure);
    let spec = Arc::new(PreparedSpec {
        dialect: dialect.clone(),
        name: name.to_string(),
        functions,
        source: source.to_string(),
        taken,
        direct_stubs,
    });
    let deftests: BTreeMap<String, Arc<CompiledFn>> = spec
        .functions
        .iter()
        .filter(|(_, function)| is_deftest_function(function))
        .map(|(name, function)| (name.clone(), Arc::clone(function)))
        .collect();
    let forms = &closure.spec.forms;
    let mut prepared = if reserved_written {
        not_run(forms)
            .into_iter()
            .map(PreparedTest::Immediate)
            .collect()
    } else {
        written_deftests(&spec, forms, &deftests, &mut misplaced)
    };
    let macro_reports = macro_deftests(forms, &deftests, &prepared);
    prepared.extend(macro_reports.into_iter().map(PreparedTest::Immediate));
    prepared.sort_by_key(PreparedTest::line);
    (prepared, outside)
}

#[cfg(test)]
fn run_deftests(
    dialect: &Dialect,
    name: &str,
    functions: BTreeMap<String, Arc<CompiledFn>>,
    source: &str,
    closure: &Closure,
) -> (Vec<TestReport>, Vec<FileFailure>) {
    let (prepared, outside) = prepare_deftests(dialect, name, functions, source, closure);
    let reports = prepared.into_iter().map(PreparedTest::run).collect();
    (reports, outside)
}

fn taken_names(dialect: &Dialect, closure: &Closure) -> BTreeSet<Arc<str>> {
    let mut taken = closure.symbols();
    for prelude in dialect.preludes() {
        let forms = top_level_forms(prelude, dialect.source_limits());
        collect_symbols(forms.iter().map(|(form, _)| form), &mut taken);
    }
    taken
}

#[derive(Clone, Copy)]
struct Spec<'a> {
    dialect: &'a Dialect,
    name: &'a str,
    functions: &'a BTreeMap<String, Arc<CompiledFn>>,
    source: &'a str,
    taken: &'a BTreeSet<Arc<str>>,
    direct_stubs: &'a DirectStubs,
}

fn each_written(
    forms: &[(Syntax, u32)],
    mut outcome: impl FnMut(&str, u32) -> TestOutcome,
) -> Vec<TestReport> {
    forms
        .iter()
        .filter_map(|(form, line)| Some((deftest_parts(form)?.0, *line)))
        .map(|(name, line)| TestReport {
            outcome: outcome(&name, line),
            name,
            line,
        })
        .collect()
}

fn not_run(forms: &[(Syntax, u32)]) -> Vec<TestReport> {
    each_written(forms, |name, line| {
        error_outcome(name, line, NOT_RUN.to_string())
    })
}

pub(crate) fn skipped(closure: &Closure) -> Vec<TestReport> {
    each_written(&closure.spec.forms, |_, _| TestOutcome::Skipped)
}

fn written_deftests(
    spec: &Arc<PreparedSpec>,
    forms: &[(Syntax, u32)],
    deftests: &BTreeMap<String, Arc<CompiledFn>>,
    misplaced: &mut BTreeMap<String, Vec<Failure>>,
) -> Vec<PreparedTest> {
    forms
        .iter()
        .filter_map(|(form, line)| Some((deftest_parts(form)?.0, *line)))
        .map(
            |(name, line)| match (misplaced.remove(&name), deftests.get(&name)) {
                (Some(failures), _) => PreparedTest::Immediate(TestReport {
                    name,
                    line,
                    outcome: TestOutcome::Failed(failures),
                }),
                (None, Some(function)) => PreparedTest::Pending {
                    spec: Arc::clone(spec),
                    name,
                    line,
                    function: Arc::clone(function),
                },
                (None, None) => PreparedTest::Immediate(TestReport {
                    outcome: error_outcome(
                        &name,
                        line,
                        format!("`(deftest {name} ...)` compiled to no deftest function"),
                    ),
                    name,
                    line,
                }),
            },
        )
        .collect()
}

fn macro_deftests(
    forms: &[(Syntax, u32)],
    deftests: &BTreeMap<String, Arc<CompiledFn>>,
    written: &[PreparedTest],
) -> Vec<TestReport> {
    let first_include = forms
        .iter()
        .find(|(form, _)| {
            matches!(
                &form.kind,
                SyntaxKind::List(items)
                    if matches!(
                        items.first(),
                        Some(Syntax { kind: SyntaxKind::Symbol(head), .. }) if head.as_ref() == "include"
                    )
            )
        })
        .map(|(_, line)| *line);
    deftests
        .keys()
        .filter(|name| !written.iter().any(|report| report.name() == name.as_str()))
        .map(|name| {
            let line = forms
                .iter()
                .find(|(form, _)| mentions(form, name))
                .map(|(_, line)| *line)
                .or(first_include)
                .unwrap_or(1);
            TestReport {
                name: name.clone(),
                line,
                outcome: error_outcome(
                    name,
                    line,
                    format!(
                        "deftest `{name}` came from an include or a macro; write `deftest` at the top level of the spec file"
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
        file: None,
        line,
        kind: FailureKind::Error(message),
    }])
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

fn is_deftest_function(function: &CompiledFn) -> bool {
    let Ok(form) = klisp::parse_form(function.expanded(), klisp::SourceLimits::default()) else {
        return false;
    };
    contains_deftest_marker(&form)
}

fn contains_deftest_marker(form: &Syntax) -> bool {
    match &form.kind {
        SyntaxKind::List(items) => {
            if let [
                Syntax {
                    kind: SyntaxKind::Symbol(bang),
                    ..
                },
                Syntax {
                    kind: SyntaxKind::List(inner),
                    ..
                },
            ] = items.as_slice()
                && bang.as_ref() == "!"
                && let [
                    Syntax {
                        kind: SyntaxKind::Symbol(head),
                        ..
                    },
                ] = inner.as_slice()
                && head.as_ref() == DEFTEST_MARKER
            {
                return true;
            }
            items.iter().any(contains_deftest_marker)
        }
        SyntaxKind::Vector(items) | SyntaxKind::Set(items) => {
            items.iter().any(contains_deftest_marker)
        }
        SyntaxKind::Map(entries) => entries
            .iter()
            .any(|(k, v)| contains_deftest_marker(k) || contains_deftest_marker(v)),
        SyntaxKind::Quote(inner) => contains_deftest_marker(inner),
        _ => false,
    }
}

enum Stop {
    Error {
        message: String,
        file: Option<String>,
        line: Option<u32>,
    },
    Exhausted(Exhausted),
    Reported,
}

impl From<String> for Stop {
    fn from(message: String) -> Self {
        Stop::Error {
            message,
            file: None,
            line: None,
        }
    }
}

impl From<Halt> for Stop {
    fn from(halt: Halt) -> Self {
        match halt {
            Halt::Error(message) => Stop::from(message),
            Halt::Exhausted(exhausted) => Stop::Exhausted(exhausted),
        }
    }
}

struct ActiveScript {
    script: Script,
    assertion: String,
    line: u32,
    stubbed: BTreeSet<String>,
}

impl ActiveScript {
    fn hinted(&self, kind: FailureKind) -> FailureKind {
        match kind {
            FailureKind::ScriptMismatch {
                index,
                expected,
                actual,
                ..
            } => FailureKind::ScriptMismatch {
                stubbed: self
                    .script
                    .name_at(index)
                    .is_some_and(|name| self.stubbed.contains(name)),
                index,
                expected,
                actual,
            },
            other => other,
        }
    }
}

struct DeftestRun<'a> {
    spec: Spec<'a>,
    name: &'a str,
    line: u32,
    path: Vec<String>,
    failures: Vec<Failure>,
    script: Option<ActiveScript>,
    stubs: Vec<StubFrame>,
    unopened_stubs: Vec<(u32, String)>,
    assertions: usize,
    meter: Meter,
}

impl<'a> DeftestRun<'a> {
    fn new(spec: Spec<'a>, name: &'a str, line: u32) -> Self {
        DeftestRun {
            spec,
            name,
            line,
            path: Vec::new(),
            failures: Vec::new(),
            script: None,
            stubs: Vec::new(),
            unopened_stubs: spec.direct_stubs.get(name).cloned().unwrap_or_default(),
            assertions: 0,
            meter: Meter::new(),
        }
    }

    fn run(mut self, function: &Arc<CompiledFn>) -> TestOutcome {
        match self.drive(function) {
            Err(Stop::Error {
                message,
                file,
                line,
            }) => self.failures.push(Failure {
                assertion: format!("(deftest {})", self.name),
                path: self.path.clone(),
                file: file.filter(|f| f != self.spec.name),
                line: line.unwrap_or(self.line),
                kind: FailureKind::Error(message),
            }),
            Err(Stop::Exhausted(exhausted)) => self.exhausted(exhausted),
            Err(Stop::Reported) => {}
            Ok(()) => self.close_open_script(),
        }
        if self.failures.is_empty() && self.assertions == 0 {
            self.failures.push(Failure {
                assertion: format!("(deftest {})", self.name),
                path: Vec::new(),
                file: None,
                line: self.line,
                kind: FailureKind::NoAssertion,
            });
        }
        if self.failures.is_empty() {
            TestOutcome::Passed
        } else {
            TestOutcome::Failed(self.failures)
        }
    }

    fn exhausted(&mut self, Exhausted { limit, owner }: Exhausted) {
        let (assertion, line) = match owner {
            Owner::WithFuel(index) => match self.meter.frame(index) {
                Some((size, line)) => (format!("(with-fuel {size} ...)"), line),
                None => (format!("(deftest {})", self.name), self.line),
            },
            Owner::Deftest => (format!("(deftest {})", self.name), self.line),
        };
        self.fail(assertion, line, FailureKind::LimitExceeded(limit));
    }

    fn drive(&mut self, function: &Arc<CompiledFn>) -> Result<(), Stop> {
        let mut journal = Journal::new();
        let mut cache = IoCache::new();
        loop {
            let grant = self.meter.grant();
            let step = function.step_cached(&[], &journal, &mut cache, &self.meter.limits(grant));
            self.meter.charge(step.fuel_used);
            match step.result.map_err(|error| call_stop(error, grant))? {
                StepResult::Done(_) => return Ok(()),
                StepResult::Command { command, .. } => match self.answer(&command)? {
                    Answer::Value(value) => journal.push(command.name, command.args, value),
                    Answer::Fail(reason) => journal.push_error(command.name, command.args, reason),
                },
                #[cfg(feature = "pipe")]
                StepResult::Pipe { terminal, .. } => {
                    let command = terminal.to_journal_command();
                    let grant = self.meter.grant();
                    let (answer, used) = crate::pipes::run_pipe(
                        function,
                        &terminal,
                        self.spec.dialect,
                        &self.stubs,
                        grant,
                        self.meter.memory(),
                    );
                    self.meter.charge(used);
                    match answer? {
                        Answer::Value(value) => journal.push(command.name, command.args, value),
                        Answer::Fail(reason) => {
                            journal.push_error(command.name, command.args, reason)
                        }
                    }
                }
                other => return Err(Stop::from(format!("unexpected step result: {other:?}"))),
            }
        }
    }

    fn answer(&mut self, command: &Command) -> Result<Answer, Stop> {
        let Some(runner) = command.name.strip_prefix(RUNNER_NAMESPACE) else {
            let Some(stub) = stub_for(&self.stubs, &command.name).cloned() else {
                return self.scripted_answer(command);
            };
            if let Some(active) = self.script.as_mut() {
                active.stubbed.insert(command.name.clone());
            }
            let grant = self.meter.grant();
            let memory = self.meter.memory();
            let (answer, used) = stub.answer(&command.args, grant, &memory);
            self.meter.charge(used);
            return answer.map_err(Stop::from);
        };
        if ASSERTIONS.contains(&runner) {
            self.assertions += 1;
        }
        match (runner, command.args.as_slice()) {
            ("deftest", []) => {}
            ("enter", [Value::Text(label)]) => self.path.push(label.to_string()),
            ("leave", []) => {
                self.path.pop();
            }
            ("is", [Value::Record(fields)]) => self.check_true(fields)?,
            ("is=", [Value::Record(fields)]) => self.check_equal(fields)?,
            ("signature?", [Value::Record(fields)]) => self.check_signature(fields)?,
            ("refused?", [Value::Record(fields)]) => self.check_refused(fields)?,
            ("runtime-error?", [Value::Record(fields)]) => self.check_runtime_error(fields)?,
            ("fails?", [Value::Record(fields)]) => self.check_fails(fields)?,
            ("with-commands", [Value::Record(fields)]) => self.start_script(fields)?,
            ("end-commands" | "left-commands", []) => self.end_script(),
            ("with-stubs", [Value::Record(fields)]) => self.start_stubs(fields)?,
            ("end-stubs", []) => {
                self.stubs.pop();
            }
            ("with-fuel", [Value::Record(fields)]) => self.start_fuel(fields)?,
            ("end-fuel", []) => self.meter.close(),
            _ => return Err(unanswered(command)),
        }
        Ok(Answer::Value(Value::Unit))
    }

    fn scripted_answer(&mut self, command: &Command) -> Result<Answer, Stop> {
        let active = self.script.as_mut().ok_or_else(|| unanswered(command))?;
        match active.script.answer(command) {
            Ok(answer) => Ok(answer),
            Err(kind) => {
                let kind = active.hinted(kind);
                let (assertion, line) = (active.assertion.clone(), active.line);
                self.fail(assertion, line, kind);
                Err(Stop::Reported)
            }
        }
    }

    fn start_script(&mut self, fields: &BTreeMap<Arc<str>, Value>) -> Result<(), Stop> {
        let text = text_field(fields, "script")?;
        let assertion = format!("(with-commands {text} ...)");
        let line = line_field(fields)?;
        let script = if self.script.is_some() {
            Err(FailureKind::Error(
                "with-commands cannot nest inside another with-commands; list every command in one script"
                    .to_string(),
            ))
        } else {
            Script::parse(text, self.spec.dialect.commands())
        };
        match script {
            Ok(script) => {
                self.script = Some(ActiveScript {
                    script,
                    assertion,
                    line,
                    stubbed: BTreeSet::new(),
                });
                Ok(())
            }
            Err(kind) => {
                self.fail(assertion, line, kind);
                Err(Stop::Reported)
            }
        }
    }

    fn start_stubs(&mut self, fields: &BTreeMap<Arc<str>, Value>) -> Result<(), Stop> {
        let text = text_field(fields, "stubs")?;
        let line = line_field(fields)?;
        let assertion = format!("(with-stubs {text} ...)");
        let written = (line, text.to_string());
        let Some(index) = self.unopened_stubs.iter().position(|key| *key == written) else {
            self.fail(
                assertion,
                self.line,
                FailureKind::Error(format!(
                    "the stubs `{text}` are not written directly in the spec file's deftest `{}`, or the block written there already opened; a macro, a helper function or a fixture produced this with-stubs, so the runner cannot check its placement",
                    self.name
                )),
            );
            return Err(Stop::Reported);
        };
        self.unopened_stubs.swap_remove(index);
        let lift = Lift {
            dialect: self.spec.dialect,
            module: self.spec.name,
            source: self.spec.source,
            taken: self.spec.taken,
        };
        match lift.frame(text) {
            Ok(frame) => {
                self.stubs.push(frame);
                Ok(())
            }
            Err(kind) => {
                self.fail(assertion, line, kind);
                Err(Stop::Reported)
            }
        }
    }

    fn start_fuel(&mut self, fields: &BTreeMap<Arc<str>, Value>) -> Result<(), Stop> {
        let text = text_field(fields, "fuel")?;
        let line = line_field(fields)?;
        let opened = fuel_amount(text)
            .map_err(FailureKind::NotLiteral)
            .and_then(|fuel| self.meter.open(fuel, line).map_err(FailureKind::Error));
        match opened {
            Ok(()) => Ok(()),
            Err(kind) => {
                self.fail(format!("(with-fuel {text} ...)"), line, kind);
                Err(Stop::Reported)
            }
        }
    }

    fn close_open_script(&mut self) {
        if let Some(active) = self.script.take() {
            let missing = active
                .script
                .missing()
                .map(|(_, command)| format!("; the first missing command is {command}"))
                .unwrap_or_default();
            self.fail(
                active.assertion,
                active.line,
                FailureKind::Error(format!(
                    "the with-commands body was left before the block ended{missing}"
                )),
            );
        }
    }

    fn end_script(&mut self) {
        let Some(active) = self.script.take() else {
            return;
        };
        self.assertions += 1;
        if let Some(kind) = active.script.finish() {
            let kind = active.hinted(kind);
            self.fail(active.assertion, active.line, kind);
        }
    }

    fn check_runtime_error(&mut self, fields: &BTreeMap<Arc<str>, Value>) -> Result<(), Stop> {
        let assertion = format!(
            "(runtime-error? {} {})",
            text_field(fields, "expected")?,
            text_field(fields, "form")?
        );
        let line = line_field(fields)?;
        let failure = match contained_text(text_field(fields, "expected")?) {
            Err(reason) => Some(FailureKind::NotLiteral(reason)),
            Ok(expected) => self.runtime_error_failure(&expected, text_field(fields, "form")?)?,
        };
        if let Some(kind) = failure {
            self.fail(assertion, line, kind);
        }
        Ok(())
    }

    fn runtime_error_failure(
        &mut self,
        expected: &str,
        form: &str,
    ) -> Result<Option<FailureKind>, Stop> {
        let grant = self.meter.grant();
        let ended = match self.lifted_call(form, grant) {
            Err(diagnostic) => return Ok(Some(FailureKind::NotLifted(diagnostic))),
            Ok(ended) => ended,
        };
        let reason = match ended {
            Err(CallError::Body { reason, .. }) => reason,
            Err(error) => match grant.exhausted(&error) {
                Some(Exhausted {
                    limit: limit @ Limit::Fuel { .. },
                    owner: Owner::WithFuel(_),
                }) if expected.contains(OUT_OF_FUEL) => limit.to_string(),
                Some(Exhausted {
                    limit: limit @ Limit::Fuel { .. },
                    owner: Owner::WithFuel(_),
                }) => {
                    return Ok(Some(FailureKind::NoRuntimeError {
                        expected: expected.to_string(),
                        actual: format!("stopped with {limit}"),
                    }));
                }
                Some(exhausted) => return Err(Stop::Exhausted(exhausted)),
                None => return Ok(Some(no_runtime_error(expected, Err(error)))),
            },
            other => return Ok(Some(no_runtime_error(expected, other))),
        };
        Ok((!reason.contains(expected)).then(|| FailureKind::Mismatch {
            expected: Value::text(expected).to_string(),
            actual: Value::text(&reason).to_string(),
        }))
    }

    fn lifted_call(
        &mut self,
        form: &str,
        grant: Grant,
    ) -> Result<Result<StepResult, CallError>, String> {
        let Spec {
            dialect,
            name,
            source,
            taken,
            ..
        } = self.spec;
        let lifted = lifted_name(taken);
        let lifted_source = format!(
            "{source}\n(def {lifted} (fn ^(io _) [] (! ({LIFTED_COMMAND} {{:value {form}}}))))"
        );
        let module = declare_module(dialect, name, &lifted_source)
            .map_err(|diagnostic| diagnostic.message)?;
        let function = module
            .get(&lifted)
            .ok_or_else(|| format!("`{form}` compiled to no function"))?;
        let outcome = function.step(&[], &Journal::new(), &self.meter.limits(grant));
        self.meter.charge_deftest(outcome.fuel_used);
        Ok(outcome.result)
    }

    fn check_fails(&mut self, fields: &BTreeMap<Arc<str>, Value>) -> Result<(), String> {
        let expected_text = text_field(fields, "expected")?;
        let assertion = format!("(fails? {expected_text} {})", text_field(fields, "form")?);
        let line = line_field(fields)?;
        let failure = match (expected_failure(expected_text), field(fields, "failure")?) {
            (Err(reason), _) => Some(FailureKind::NotLiteral(reason)),
            (Ok(expected), Value::Option(None)) => Some(FailureKind::NoFailure {
                expected: expected.to_string(),
            }),
            (Ok(expected), Value::Option(Some(actual))) => {
                (expected != **actual).then(|| FailureKind::Mismatch {
                    expected: expected.to_string(),
                    actual: actual.to_string(),
                })
            }
            (Ok(_), other) => return Err(format!("`:failure` is not an option: {other}")),
        };
        if let Some(kind) = failure {
            self.fail(assertion, line, kind);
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
        let Some(function) = self.spec.functions.get(name) else {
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
        let failure = match (contained_text(expected_text), text_literal(source_text)) {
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
            file: None,
            line,
            kind,
        });
    }
}

fn no_runtime_error(expected: &str, ended: Result<StepResult, CallError>) -> FailureKind {
    let actual = match ended {
        Err(error) => format!("stopped with {error:?}"),
        Ok(StepResult::Command { command, .. }) if command.name == LIFTED_COMMAND => {
            lifted_value(&command.args)
        }
        Ok(StepResult::Command { command, .. }) => {
            format!("suspended on the command `{}`", command.name)
        }
        Ok(StepResult::Done(value)) => format!("returned {value}"),
        #[cfg(feature = "pipe")]
        Ok(StepResult::Pipe { terminal, .. }) => format!(
            "suspended on the pipe `{}`",
            terminal.to_journal_command().name
        ),
        Ok(other) => format!("stopped with {other:?}"),
    };
    FailureKind::NoRuntimeError {
        expected: expected.to_string(),
        actual,
    }
}

fn fuel_amount(text: &str) -> Result<u64, String> {
    match expected_value(text)? {
        Value::Int(fuel) if fuel > 0 => u64::try_from(fuel).map_err(|error| error.to_string()),
        _ => Err(format!(
            "`{text}` is not a positive int literal; with-fuel takes the fuel its body may spend"
        )),
    }
}

fn unanswered(command: &Command) -> Stop {
    Stop::from(format!("no runner answers the command `{}`", command.name))
}

fn call_stop(error: CallError, grant: Grant) -> Stop {
    if let Some(exhausted) = grant.exhausted(&error) {
        return Stop::Exhausted(exhausted);
    }
    match error {
        CallError::Body {
            reason,
            pos,
            source,
        } => Stop::Error {
            message: reason,
            file: source,
            line: Some(pos.line),
        },
        CallError::IoError(failure) => {
            Stop::from(format!("uncaught failure {}", Value::text(&failure)))
        }
        other => Stop::from(format!("{other:?}")),
    }
}

fn lifted_name(taken: &BTreeSet<Arc<str>>) -> String {
    (0..)
        .map(|n| format!("{LIFTED_NAME}-{n}"))
        .find(|name| !taken.contains(name.as_str()))
        .unwrap_or_else(|| LIFTED_NAME.to_string())
}

fn lifted_value(args: &[Value]) -> String {
    match args {
        [Value::Record(fields)] => fields.get("value").map_or_else(
            || "returned".to_string(),
            |value| format!("returned {value}"),
        ),
        _ => "returned".to_string(),
    }
}

fn expected_failure(text: &str) -> Result<Value, String> {
    match expected_value(text)? {
        expected @ Value::Text(_) => Ok(expected),
        _ => Err(format!(
            "`{text}` is not a text literal; failures are text until ADR-022 makes them typed"
        )),
    }
}

fn contained_text(text: &str) -> Result<String, String> {
    let expected = text_literal(text)?;
    if expected.trim().is_empty() {
        return Err("the expected text is empty and would match any message".to_string());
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

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, BTreeSet};
    use std::sync::Arc;

    use klisp::{
        BoundaryType, CommandSig, CommandType, Dialect, Journal, StepResult, Value, declare_module,
    };

    use super::{DeftestRun, Spec, run_deftests, spec_dialect};
    use crate::closure::Closure;
    use crate::meter::Meter;
    use crate::{Failure, FailureKind, TestOutcome};

    fn declared(dialect: &Dialect, source: &str) -> BTreeMap<String, Arc<klisp::CompiledFn>> {
        declare_module(dialect, "one", source)
            .unwrap()
            .into_functions()
            .into_iter()
            .map(|(name, function)| (name, Arc::new(function)))
            .collect()
    }

    #[test]
    fn given_a_written_deftest_that_compiled_to_no_deftest_function_when_run_then_it_is_reported_as_an_error()
     {
        let dialect = spec_dialect(&Dialect::new());
        let no_fixtures =
            |name: &str| -> Result<String, String> { Err(format!("`{name}` not found")) };

        let source = "(deftest shadowed\n  (is true))";
        let closure = Closure::load("one", source, dialect.source_limits(), &no_fixtures);

        let (reports, failures) = run_deftests(&dialect, "one", BTreeMap::new(), source, &closure);

        assert_eq!(failures, vec![]);
        assert_eq!(reports.len(), 1);
        assert_eq!((reports[0].name.as_str(), reports[0].line), ("shadowed", 1));
        assert!(
            matches!(&reports[0].outcome, TestOutcome::Failed(failed) if matches!(&failed[0].kind, FailureKind::Error(message) if message.contains("no deftest function"))),
            "{:?}",
            reports[0].outcome
        );
    }

    #[test]
    fn given_a_script_still_open_when_the_deftest_returns_then_the_deftest_fails_at_the_block() {
        let dialect = spec_dialect(&Dialect::new());
        let source = "(deftest open\n  (! (spec/with-commands {:script \"[]\" :line 2})))";
        let functions = declared(&dialect, source);
        let taken = BTreeSet::new();
        let spec = Spec {
            dialect: &dialect,
            name: "one",
            functions: &functions,
            source,
            taken: &taken,
            direct_stubs: &BTreeMap::new(),
        };

        let outcome = DeftestRun::new(spec, "open", 1).run(&functions["open"]);

        assert_eq!(
            outcome,
            TestOutcome::Failed(vec![Failure {
                assertion: "(with-commands [] ...)".to_string(),
                path: vec![],
                file: None,
                line: 2,
                kind: FailureKind::Error(
                    "the with-commands body was left before the block ended".to_string()
                ),
            }])
        );
    }

    #[test]
    fn given_a_host_command_journaled_as_failed_when_fails_is_asserted_then_its_error_text_is_the_failure()
     {
        let host = Dialect::new().command(CommandSig::new(
            "post",
            vec![CommandType::Scalar(BoundaryType::Text)],
            CommandType::Scalar(BoundaryType::Int),
        ));
        let dialect = spec_dialect(&host);
        let source = "(deftest posts\n  (fails? \"refused\" (post \"a\"))\n  (fails? \"other\" (post \"b\")))";
        let functions = declared(&dialect, source);
        let function = &functions["posts"];
        let taken = BTreeSet::new();
        let spec = Spec {
            dialect: &dialect,
            name: "one",
            functions: &functions,
            source,
            taken: &taken,
            direct_stubs: &BTreeMap::new(),
        };
        let mut run = DeftestRun::new(spec, "posts", 1);
        let mut journal = Journal::new();
        let meter = Meter::new();

        loop {
            match function
                .step(&[], &journal, &meter.limits(meter.grant()))
                .result
                .unwrap()
            {
                StepResult::Done(_) => break,
                StepResult::Command { command, .. } if command.name == "post" => {
                    journal.push_error(command.name, command.args, "refused");
                }
                StepResult::Command { command, .. } => {
                    assert!(run.answer(&command).is_ok(), "{}", command.name);
                    journal.push(command.name, command.args, Value::Unit);
                }
                other => panic!("unexpected {other:?}"),
            }
        }

        assert_eq!(
            run.failures,
            vec![Failure {
                assertion: "(fails? \"other\" (post \"b\"))".to_string(),
                path: vec![],
                file: None,
                line: 3,
                kind: FailureKind::Mismatch {
                    expected: "\"other\"".to_string(),
                    actual: "\"refused\"".to_string(),
                },
            }]
        );
    }
}
