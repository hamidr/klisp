use std::io;
use std::path::Path;
use std::process::ExitCode;

use klisp::{Dialect, Value};
use libtest_mimic::{Arguments, Completion, Failed, Trial};

use crate::requires::skip_reason;
use crate::{
    Failure, FailureKind, FileReport, Outcome, PreparedFile, Report, TestOutcome, module_name,
    prepare_dir,
};

/// One harness entry: a `deftest`, a spec file that was refused, or a skipped
/// spec file with no `deftest` written at its top level.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Entry {
    /// `file::deftest` with `file` relative to the spec directory and `/`-separated;
    /// a refused file's entry, the entry holding a file's authoring errors
    /// outside any `deftest`, and a skipped file's entry when no `deftest` is
    /// written at its top level, are named by its path alone.
    pub name: String,
    /// The rendered failure, or `None` when the entry passed or was skipped.
    ///
    /// Each failed assertion renders as `file:line: assertion`, then the
    /// `testing` path joined with ` > `, then `expected:` and `actual:` lines, a
    /// rejected literal, or the error that stopped the `deftest`.
    pub failure: Option<String>,
    /// Why the entry did not run, for a file that is [`Outcome::Skipped`],
    /// such as ``(requires pipe): the runner was built without the `pipe`
    /// feature``; `None` when it ran.
    pub skipped: Option<String>,
}

impl Report {
    /// Flattens the report into one [`Entry`] per `deftest`, one per refused
    /// spec file, one per skipped spec file with no `deftest` written at its
    /// top level, and one per file with authoring errors outside any `deftest`
    /// (before that file's `deftest` entries), in file and line order.
    pub fn entries(&self) -> Vec<Entry> {
        self.files.iter().flat_map(file_entries).collect()
    }
}

/// Declares the specs under `dir` and wraps each entry as a libtest-mimic
/// [`Trial`] that executes its `deftest` body lazily when run, for hosts that
/// combine spec trials with their own. A skipped entry is an ignored trial;
/// run anyway with `--include-ignored`, it reports ignored again with its
/// [`Entry::skipped`] reason, never passed.
///
/// # Errors
///
/// Returns an IO error when `dir` or a file under it cannot be read.
pub fn trials(dialect: &Dialect, dir: impl AsRef<Path>) -> io::Result<Vec<Trial>> {
    Ok(prepare_dir(dialect, dir.as_ref())?
        .into_iter()
        .flat_map(prepared_file_trials)
        .collect())
}

fn prepared_file_trials(file: PreparedFile) -> Vec<Trial> {
    let file_name = module_name(&file.path);
    match file.outcome {
        Outcome::Refused(diagnostic) => vec![Trial::test(file_name, move || {
            Err(Failed::from(diagnostic))
        })],
        Outcome::Skipped(feature) => {
            let reason = skip_reason(&feature);
            let skipped = |name: String| {
                let reason = reason.clone();
                Trial::ignorable_test(name, move || Ok(Completion::ignored_with(reason)))
                    .with_ignored_flag(true)
            };
            if file.tests.is_empty() {
                vec![skipped(file_name)]
            } else {
                file.tests
                    .into_iter()
                    .map(|test| skipped(format!("{file_name}::{}", test.name())))
                    .collect()
            }
        }
        Outcome::Declared => {
            let mut out = Vec::new();
            if !file.failures.is_empty() {
                let rendered = file
                    .failures
                    .iter()
                    .map(|located| render_failure(&located.file, &located.failure))
                    .collect::<Vec<_>>()
                    .join("\n\n");
                out.push(Trial::test(file_name.clone(), move || {
                    Err(Failed::from(rendered))
                }));
            } else if file.tests.is_empty() {
                out.push(Trial::test(file_name, || Ok(())));
                return out;
            }
            for test in file.tests {
                let entry_name = format!("{file_name}::{}", test.name());
                let file_for_render = file_name.clone();
                out.push(Trial::test(entry_name, move || {
                    let report = test.run();
                    render_outcome(&file_for_render, &report.outcome)
                        .map_or(Ok(()), |text| Err(Failed::from(text)))
                }));
            }
            out
        }
    }
}

/// Entry point for a `harness = false` test target: runs the specs under `dir`
/// as one `cargo test` entry per `deftest`, named `file::deftest`, honoring the
/// libtest command line (name filters, `--exact`, `--list`, `--quiet`). Files
/// skipped for a missing feature (such as `(requires pipe)`) are reported as
/// ignored entries with their skip reason.
///
/// ```no_run
/// fn main() -> std::process::ExitCode {
///     let dialect = klisp::Dialect::new().with_standard_prelude();
///     klisp_spec::harness(&dialect, concat!(env!("CARGO_MANIFEST_DIR"), "/specs"))
/// }
/// ```
pub fn harness(dialect: &Dialect, dir: impl AsRef<Path>) -> ExitCode {
    let dir = dir.as_ref();
    let args = Arguments::from_args();
    match trials(dialect, dir) {
        Ok(trials) => libtest_mimic::run(&args, trials).exit_code(),
        Err(error) => {
            eprintln!("cannot read spec directory `{}`: {error}", dir.display());
            ExitCode::FAILURE
        }
    }
}

fn file_entries(file: &FileReport) -> Vec<Entry> {
    let file_name = module_name(&file.path);
    match &file.outcome {
        Outcome::Refused(diagnostic) => vec![Entry {
            name: file_name,
            failure: Some(diagnostic.clone()),
            skipped: None,
        }],
        Outcome::Skipped(feature) => {
            let skipped = |name: String| Entry {
                name,
                failure: None,
                skipped: Some(skip_reason(feature)),
            };
            if file.tests.is_empty() {
                vec![skipped(file_name)]
            } else {
                file.tests
                    .iter()
                    .map(|test| skipped(format!("{file_name}::{}", test.name)))
                    .collect()
            }
        }
        Outcome::Declared => {
            let authoring = (!file.failures.is_empty()).then(|| Entry {
                name: file_name.clone(),
                failure: Some(
                    file.failures
                        .iter()
                        .map(|located| render_failure(&located.file, &located.failure))
                        .collect::<Vec<_>>()
                        .join("\n\n"),
                ),
                skipped: None,
            });
            if authoring.is_none() && file.tests.is_empty() {
                return vec![Entry {
                    name: file_name,
                    failure: None,
                    skipped: None,
                }];
            }
            authoring
                .into_iter()
                .chain(file.tests.iter().map(|test| Entry {
                    name: format!("{file_name}::{}", test.name),
                    failure: render_outcome(&file_name, &test.outcome),
                    skipped: None,
                }))
                .collect()
        }
    }
}

fn render_outcome(file: &str, outcome: &TestOutcome) -> Option<String> {
    match outcome {
        TestOutcome::Passed | TestOutcome::Skipped => None,
        TestOutcome::Failed(failures) => Some(
            failures
                .iter()
                .map(|failure| render_failure(file, failure))
                .collect::<Vec<_>>()
                .join("\n\n"),
        ),
    }
}

fn render_failure(file: &str, failure: &Failure) -> String {
    let location = failure.file.as_deref().unwrap_or(file);
    let mut lines = vec![format!(
        "{location}:{}: {}",
        failure.line, failure.assertion
    )];
    if !failure.path.is_empty() {
        lines.push(format!("  testing: {}", failure.path.join(" > ")));
    }
    match &failure.kind {
        FailureKind::Mismatch { expected, actual }
            if failure.assertion.starts_with("(refused? ") =>
        {
            lines.push(format!(
                "  expected: refused with a diagnostic containing {expected}"
            ));
            lines.push(format!("  actual: {actual}"));
        }
        FailureKind::Mismatch { expected, actual } => {
            lines.push(format!("  expected: {expected}"));
            lines.push(format!("  actual: {actual}"));
        }
        FailureKind::NotLiteral(reason)
            if failure.assertion.starts_with("(with-commands ") =>
        {
            lines.push(format!("  {reason}"));
        }
        FailureKind::NotLiteral(reason) => {
            lines.push(format!("  argument is not a literal: {reason}"));
        }
        FailureKind::UnknownFunction(name) => lines.push(format!(
            "  no public boundary-typed function `{name}` in the spec module"
        )),
        FailureKind::Declared { expected } => {
            lines.push(format!(
                "  expected: refused with a diagnostic containing {}",
                Value::text(expected)
            ));
            lines.push("  actual: the source declared".to_string());
        }
        FailureKind::NoRuntimeError { expected, actual } => {
            lines.push(format!(
                "  expected: a runtime error containing {}",
                Value::text(expected)
            ));
            lines.push(format!("  actual: {actual}"));
        }
        FailureKind::NoFailure { expected } => {
            lines.push(format!("  expected: a failure equal to {expected}"));
            lines.push("  actual: the action succeeded".to_string());
        }
        FailureKind::NotLifted(diagnostic) => lines.push(format!(
            "  the expression does not declare as its own function in the spec module: {diagnostic}"
        )),
        FailureKind::Misplaced if failure.assertion.starts_with("(with-stubs ") => lines.push(
            "  with-stubs must sit directly in a deftest, or in a testing, with-commands, with-stubs or with-fuel block that is itself direct, so its stubs never see a local binding"
                .to_string(),
        ),
        FailureKind::Misplaced => lines.push(
            "  runtime-error? must sit directly in a deftest, testing or with-fuel block, where it runs as its own call"
                .to_string(),
        ),
        FailureKind::ScriptMismatch {
            index,
            expected,
            actual,
            stubbed,
        } => {
            lines.push(format!("  index: {index}"));
            lines.push(format!(
                "  expected: {}",
                expected.as_deref().unwrap_or("no further command")
            ));
            lines.push(format!(
                "  actual: {}",
                actual
                    .as_deref()
                    .unwrap_or("the block ended without issuing it")
            ));
            if *stubbed {
                lines.push(
                    "  hint: a with-stubs stub answers commands of this name, so the script never sees them"
                        .to_string(),
                );
            }
        }
        FailureKind::UnknownCommand(name) => lines.push(format!(
            "  the host dialect declares no command or pipe source `{name}`; runner commands (`spec/...`) cannot be scripted or stubbed"
        )),
        FailureKind::AnswerType {
            index,
            command,
            answer,
        } => {
            lines.push(format!("  index: {index}"));
            lines.push(format!(
                "  the answer {answer} is not of the declared result type of {command}"
            ));
        }
        FailureKind::StubRefused {
            command,
            diagnostic,
        } => lines.push(format!(
            "  the stub for `{command}` was refused when lifted into the spec module: {diagnostic}"
        )),
        FailureKind::Error(message) => lines.push(format!("  error: {message}")),
        FailureKind::LimitExceeded(limit) => lines.push(format!("  limit: {limit}")),
        FailureKind::Reserved { name } => lines.push(format!(
            "  `{name}` is reserved by the spec runner: `spec/` names are its own commands and macros, which only its prelude may write"
        )),
        FailureKind::NoAssertion => lines.push(
            "  no assertion: the deftest ran to its end without checking anything; add an is, signature?, refused?, runtime-error?, fails? or with-commands"
                .to_string(),
        ),
    }
    lines.join("\n")
}
