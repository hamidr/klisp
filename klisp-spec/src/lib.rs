//! `klisp-spec` runs klisp spec files (`**/*.spec.klisp`) against a host [`Dialect`].

use std::io;
use std::path::{Path, PathBuf};

use klisp::{Dialect, read_confined_file};

mod deftest;
mod harness;
mod literal;

pub use harness::{Entry, harness, trials};

/// Outcome of declaring one spec file as a module.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The file declared as a module.
    Declared,
    /// The file was refused; holds the rendered diagnostic.
    Refused(String),
}

/// One spec file found by [`run`] and its outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileReport {
    /// Path of the spec file relative to the directory given to [`run`].
    pub path: PathBuf,
    /// Whether the file declared, or the diagnostic it was refused with.
    pub outcome: Outcome,
    /// Every top-level `deftest` in source order; empty when the file was refused.
    pub tests: Vec<TestReport>,
}

/// One `deftest` run by [`run`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TestReport {
    /// The name given to `deftest`.
    pub name: String,
    /// Line where the `deftest` form starts.
    pub line: u32,
    /// Whether every assertion held.
    pub outcome: TestOutcome,
}

/// Outcome of one `deftest`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum TestOutcome {
    /// Every assertion held and the body finished.
    Passed,
    /// At least one assertion failed or the body stopped with an error.
    Failed(Vec<Failure>),
}

/// One failed assertion, or the error that ended a `deftest`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// The assertion as canonical klisp text, or the `deftest` head for errors.
    pub assertion: String,
    /// Labels of the enclosing `testing` blocks, outermost first.
    pub path: Vec<String>,
    /// Line of the assertion's checked form, or of the `deftest` for errors.
    pub line: u32,
    /// What went wrong.
    pub kind: FailureKind,
}

/// Why a [`Failure`] was reported.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FailureKind {
    /// The actual value differs from the expected one; both rendered as klisp values.
    Mismatch {
        /// The expected value: the literal of `(is (= <literal> expr))`, `true`,
        /// the signature text of `signature?` or the diagnostic text of `refused?`.
        expected: String,
        /// The value klisp computed, the function's displayed signature, or the
        /// refusal's diagnostic message.
        actual: String,
    },
    /// An argument that must be a literal is not one: the expected side of
    /// `(is (= <literal> expr))`, either text of `refused?`, the signature text
    /// of `signature?`, or its name side when that is not a symbol. Empty
    /// diagnostic text in `refused?` is rejected here too, since it would
    /// match any refusal.
    NotLiteral(String),
    /// `signature?` named no public boundary-typed function of the spec module.
    UnknownFunction(String),
    /// The source given to `refused?` declared instead of being refused.
    Declared {
        /// The diagnostic text the refusal was expected to contain.
        expected: String,
    },
    /// The body stopped (a runtime error or a command no runner answers), or the
    /// `deftest` could not run: written so it compiled to no deftest function, or
    /// produced by a macro instead of written at the top level.
    Error(String),
}

/// Result of [`run`]: every spec file found, sorted by path.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    /// Per-file outcomes in sorted path order.
    pub files: Vec<FileReport>,
}

/// Finds every `*.spec.klisp` file under `dir`, recursively, declares each as a
/// module with `dialect` plus the spec prelude, and runs each top-level `deftest`.
///
/// The spec prelude defines `deftest`, `testing`, `(is expr)` and
/// `(is (= <literal> expr))`. Assertions expand to `spec/` commands the runner
/// answers: `(is expr)` passes when `expr` is `true`, and in
/// `(is (= <literal> expr))` the expected side is never evaluated by klisp; the
/// runner reads its source text, refuses anything but a literal, builds the
/// value in Rust and compares it with `Value` equality.
///
/// `(signature? "(int) -> text" name)` passes when the public boundary-typed
/// function `name` of the spec module displays exactly that signature, after
/// trimming; `name` is read as a symbol and never evaluated.
/// `(refused? "<diagnostic text>" "<source>")` declares `<source>` as a fresh
/// module with the spec dialect, its confined `include` loader included, and
/// passes when declaration fails with a diagnostic message containing the
/// expected text. Both arguments of each must be text literals; the runner
/// decodes their `\"`, `\\`, `\n`, `\r` and `\t` escapes and rejects anything
/// else, and empty diagnostic text, as [`FailureKind::NotLiteral`].
///
/// `(include "path")` in a spec file reads `path` relative to `dir` and refuses
/// anything outside it, replacing any loader `dialect` has. Included fixture
/// files that do not end in `.spec.klisp` are not run as specs. A `deftest`
/// produced by a macro, or one that compiles to no deftest function, is
/// reported as a [`FailureKind::Error`].
///
/// # Errors
///
/// Returns an IO error when `dir` or a file under it cannot be read.
pub fn run(dialect: &Dialect, dir: impl AsRef<Path>) -> io::Result<Report> {
    let dir = dir.as_ref();
    let mut paths = Vec::new();
    find_spec_files(dir, &mut paths)?;
    paths.sort();
    let root = dir.to_path_buf();
    let max_bytes = dialect.source_limits().max_bytes;
    let spec_dialect = deftest::spec_dialect(dialect)
        .with_loader(move |name| read_confined_file(&root, name, max_bytes));
    let files = paths
        .into_iter()
        .map(|path| run_spec_file(&spec_dialect, dir, path))
        .collect::<io::Result<_>>()?;
    Ok(Report { files })
}

const SPEC_SUFFIX: &str = ".spec.klisp";

fn find_spec_files(dir: &Path, found: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        if entry.file_type()?.is_dir() {
            find_spec_files(&path, found)?;
        } else if is_spec_file(&path) {
            found.push(path);
        }
    }
    Ok(())
}

fn is_spec_file(path: &Path) -> bool {
    path.is_file()
        && path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.len() > SPEC_SUFFIX.len() && name.ends_with(SPEC_SUFFIX))
}

fn run_spec_file(dialect: &Dialect, dir: &Path, path: PathBuf) -> io::Result<FileReport> {
    let source = std::fs::read_to_string(&path)?;
    let relative = path.strip_prefix(dir).unwrap_or(&path).to_path_buf();
    let name = module_name(&relative);
    let (outcome, tests) = match klisp::declare_module(dialect, &name, &source) {
        Ok(module) => (
            Outcome::Declared,
            deftest::run_deftests(dialect, &module, &source),
        ),
        Err(diagnostic) => (
            Outcome::Refused(diagnostic.render(&name, &source)),
            Vec::new(),
        ),
    };
    Ok(FileReport {
        path: relative,
        outcome,
        tests,
    })
}

pub(crate) fn module_name(relative: &Path) -> String {
    relative
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}
