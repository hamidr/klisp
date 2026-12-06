//! `klisp-spec` runs klisp spec files (`**/*.spec.klisp`) against a host [`Dialect`].

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use klisp::{Dialect, read_confined_file};

use closure::Closure;
use requires::Requirement;

mod closure;
mod coverage;
mod deftest;
mod docs;
mod harness;
mod literal;
mod meter;
#[cfg(feature = "pipe")]
mod pipes;
mod placement;
mod requires;
mod reserved;
mod script;
mod stubs;
mod written;

pub use coverage::{Coverage, Gap, UNCOVERED_FILE, coverage, coverage_harness};
pub use docs::{docs_harness, docs_trials, run_docs};
pub use harness::{Entry, harness, trials};

/// Outcome of declaring one spec file as a module.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Outcome {
    /// The file declared as a module.
    Declared,
    /// The file was refused; holds klisp's rendered diagnostic, or the
    /// runner's for a `requires` form that is misplaced or names a feature
    /// the runner does not know.
    Refused(String),
    /// The file starts with `(requires <feature>)` naming a feature this
    /// runner was built without; holds the feature's name. The file was not
    /// declared and none of its `deftest`s ran.
    Skipped(String),
}

/// An authoring error outside any `deftest`, in the spec file or in a fixture
/// it includes directly or through other fixtures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileFailure {
    /// The file the error is in: the spec file's path, or the fixture's name as
    /// written in its `include`, both relative to the spec directory.
    pub file: String,
    /// The error; its `line` counts within `file`.
    pub failure: Failure,
}

/// One spec file found by [`run`] and its outcome.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct FileReport {
    /// Path of the spec file relative to the directory given to [`run`].
    pub path: PathBuf,
    /// Whether the file declared, the diagnostic it was refused with, or the
    /// feature it was skipped for.
    pub outcome: Outcome,
    /// Every top-level `deftest` in source order; empty when the file was
    /// refused. For a skipped file, each `deftest` written at its top level,
    /// found by reading the source, as [`TestOutcome::Skipped`].
    pub tests: Vec<TestReport>,
    /// Authoring errors outside any `deftest`, such as a `runtime-error?` in a
    /// helper function or a macro template, and every `spec/` name written
    /// anywhere ([`FailureKind::Reserved`]), in the spec file first and then in
    /// each included fixture in include order; empty when the file was refused
    /// or skipped.
    /// A fixture included by several spec files is reported under each of them.
    pub failures: Vec<FileFailure>,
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
    /// The body finished, it recorded at least one assertion, and every
    /// assertion held.
    Passed,
    /// At least one assertion failed, the body stopped with an error, or it
    /// finished without recording an assertion ([`FailureKind::NoAssertion`]).
    Failed(Vec<Failure>),
    /// The `deftest` did not run because its file is [`Outcome::Skipped`].
    Skipped,
}

/// One failed assertion, or the error that ended a `deftest`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure {
    /// The assertion as canonical klisp text, or the `deftest` head for errors.
    pub assertion: String,
    /// Labels of the enclosing `testing` blocks, outermost first.
    pub path: Vec<String>,
    /// Source file where the failure occurred when it differs from the spec
    /// file (for example an included fixture), or `None` for the spec file.
    pub file: Option<String>,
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
    #[non_exhaustive]
    Mismatch {
        /// The expected value: the literal of `(is (= <literal> expr))`, `true`,
        /// the signature text of `signature?`, the diagnostic text of `refused?`,
        /// the message text of `runtime-error?` or the failure literal of
        /// `fails?`.
        expected: String,
        /// The value klisp computed, the function's displayed signature, the
        /// refusal's diagnostic message, the runtime error's message, or the
        /// failure the action of `fails?` ended with.
        actual: String,
    },
    /// An argument that must be a literal is not one: the expected side of
    /// `(is (= <literal> expr))`, either text of `refused?`, the message text of
    /// `runtime-error?`, the signature text of `signature?`, or its name side
    /// when that is not a symbol. The expected side of `fails?` is rejected
    /// here too when it is a literal but not text. Empty expected text in `refused?` or
    /// `runtime-error?` is rejected here too, since it would match any message.
    /// A `with-commands` script that is not command and literal pairs, or whose
    /// arguments do not fit the command's declared parameters, is rejected here,
    /// as are `with-stubs` stubs that are not a map keyed by names and a
    /// `with-fuel` amount that is not a positive int literal.
    NotLiteral(String),
    /// `signature?` named no public boundary-typed function of the spec module.
    UnknownFunction(String),
    /// The source given to `refused?` declared instead of being refused.
    #[non_exhaustive]
    Declared {
        /// The diagnostic text the refusal was expected to contain.
        expected: String,
    },
    /// The lifted call of `runtime-error?` ended without a runtime error.
    #[non_exhaustive]
    NoRuntimeError {
        /// The message text the runtime error was expected to contain.
        expected: String,
        /// How the call ended instead: `returned <value>`, a suspension naming
        /// the command, the non-runtime error that stopped it, or
        /// `stopped with out of fuel: ...` when it ran out an enclosing
        /// `with-fuel` budget and the expected text lacks `out of fuel`.
        actual: String,
    },
    /// The action of `fails?` succeeded instead of failing. Its value is not
    /// shown: the action may have any type, and only boundary-typed values
    /// reach the runner.
    #[non_exhaustive]
    NoFailure {
        /// The failure the action was expected to end with, rendered as a klisp
        /// value.
        expected: String,
    },
    /// The expression of `runtime-error?` did not declare as its own function in
    /// the spec module, for example because it names a `let` local; holds the
    /// diagnostic message.
    NotLifted(String),
    /// `runtime-error?` was written somewhere other than directly in a `deftest`
    /// or in a `testing` or `with-fuel` block that is itself direct, or
    /// `with-stubs` somewhere other than directly in a `deftest` or in a
    /// `testing`, `with-commands`, `with-stubs` or `with-fuel` block that is
    /// itself direct: for example inside `let`,
    /// `fn`, `match`, `if`, `is`, a user macro call, a helper function, a
    /// fixture or a macro template. Found by reading the spec source before
    /// anything runs, so code that never runs is reported too; a `deftest` with
    /// this authoring error is not run.
    Misplaced,
    /// The commands issued inside `with-commands` differ from its script. The
    /// `deftest` stops at a differing or extra command, since the script holds no
    /// answer for it, and goes on after a block that ended, by returning or by
    /// a failure caught outside it, with commands still missing.
    #[non_exhaustive]
    ScriptMismatch {
        /// Zero-based position in the script of the first difference, counting
        /// only host commands: the runner's own `spec/` commands never count.
        index: usize,
        /// The scripted command at `index` as klisp call text, or `None` when the
        /// body issued more commands than scripted.
        expected: Option<String>,
        /// The command the body issued at `index` as klisp call text, or `None`
        /// when the block ended without issuing it.
        actual: Option<String>,
        /// Whether a `with-stubs` stub answered a command with the expected
        /// command's name while the script was open, so the script never saw
        /// it: a stubbed name is always answered by its stub.
        stubbed: bool,
    },
    /// A `with-commands` script or a `with-stubs` map names a command (or, for
    /// `with-stubs`, a pipe source) the host dialect does not declare, or a
    /// runner command in the `spec/` namespace, which can never be scripted or
    /// stubbed (a `spec/` name written in the spec is refused before anything
    /// runs as [`FailureKind::Reserved`]). The `deftest` stops before the body
    /// runs.
    UnknownCommand(String),
    /// A `with-commands` script answers a command with a literal outside that
    /// command's declared result type. The `deftest` stops before the body runs.
    #[non_exhaustive]
    AnswerType {
        /// Zero-based position of the command in the script.
        index: usize,
        /// The scripted command as klisp call text.
        command: String,
        /// The scripted answer rendered as a klisp value.
        answer: String,
    },
    /// A `with-stubs` stub did not declare as the answer to its command or pipe
    /// source: its result is outside the command's declared result type (a list
    /// of the declared element type for a pipe source), it takes another number
    /// of arguments, or it names something the spec module does not define.
    /// The `deftest` stops before the body runs.
    #[non_exhaustive]
    StubRefused {
        /// The command or pipe source the stub answers.
        command: String,
        /// The declaration diagnostic's message.
        diagnostic: String,
    },
    /// The body stopped (a runtime error, a command or pipe source no runner
    /// answers, a stub that ended without answering for a reason other than a
    /// runtime error, a `with-stubs` that a macro or a fixture produced, or a
    /// `with-commands` nested inside another's body), a `with-commands` script
    /// was still open when the `deftest` returned, or the
    /// `deftest` could not run: written so it compiled to no deftest function, or
    /// produced by a macro instead of written at the top level. As a file-level
    /// failure at an `include`, the runner could not read that fixture to check
    /// it for misplaced forms although klisp declared the spec file. A
    /// `with-fuel` amount larger than its enclosing budget, which would not
    /// lower it, stops the `deftest` here too before the body runs. Every
    /// `deftest` of a spec file that, or whose fixtures, write a
    /// [`FailureKind::Reserved`] name fails here without running, with a
    /// message starting `not run: `.
    Error(String),
    /// The `deftest` ran out of a limit and stopped there; it never passes. The
    /// failure's assertion and line name the budget that ran out: the `deftest`
    /// for its own fuel, memory or command cap, or the `(with-fuel n ...)` block
    /// whose fuel ran out.
    LimitExceeded(Limit),
    /// The spec file or a fixture it includes writes a `spec/` name, which
    /// only the spec prelude may write, or a `defdata` whose constructors
    /// land in `spec/`, found by reading the source before anything runs.
    /// Reported as a file-level failure at the file and line where the name
    /// is written; while any exists, no `deftest` in the spec file runs, and
    /// each fails with a [`FailureKind::Error`] saying so. Defining or
    /// binding any other name the runner reserves is refused by klisp
    /// itself, see [`run`].
    #[non_exhaustive]
    Reserved {
        /// The `spec/` name as written, or a `defdata` constructor's
        /// qualified name.
        name: String,
    },
    /// The `deftest` ran to its end without failing and without recording
    /// an assertion, so it checked nothing. An assertion is an answered
    /// `is`, `signature?`, `refused?`, `runtime-error?` or `fails?`, or a
    /// `with-commands` block whose end the runner reached, by when it has
    /// compared every command the body issued against the script and found
    /// none missing. `testing`, `with-stubs` and `with-fuel` check nothing on
    /// their own. Reported at the `deftest`'s own line.
    NoAssertion,
}

/// Fuel a `deftest` may spend in all, across its own steps, its `with-stubs`
/// stub calls and its `runtime-error?` lifts: klisp's [`klisp::DEFAULT_FUEL`].
pub const DEFAULT_SPEC_FUEL: u64 = klisp::DEFAULT_FUEL;

/// Bytes of klisp heap a `deftest` may hold charged at once, across its own
/// steps, its stub calls, its `runtime-error?` lifts and each pipe it awaits:
/// two `Value` slots for each unit of [`DEFAULT_SPEC_FUEL`], so only allocation
/// that outpaces fuel, such as records with long field names, reaches it.
pub const DEFAULT_MEMORY_BYTES: usize = 64 * 1024 * 1024;

/// Host commands, the runner's own `spec/` commands included, a `deftest` may
/// issue. Each one adds an entry to the journal the runner keeps in Rust, which
/// neither fuel nor the memory budget sees, so this cap bounds it. Each step
/// also compares the journal with the one cached at the previous step, so a
/// step costs time that grows with the journal's length; the cap may rise once
/// that cost is linear.
pub const MAX_COMMANDS: usize = 8_192;

const OUT_OF_FUEL: &str = "out of fuel";

/// A limit a `deftest` ran out of.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Limit {
    /// The fuel budget ran out: [`DEFAULT_SPEC_FUEL`] for the `deftest`, or `n`
    /// for `(with-fuel n ...)`.
    Fuel {
        /// The budget's size.
        budget: u64,
    },
    /// The klisp heap charged at once reached [`DEFAULT_MEMORY_BYTES`].
    Memory {
        /// The cap in bytes.
        bytes: usize,
    },
    /// The `deftest` issued more than [`MAX_COMMANDS`] commands.
    Commands {
        /// The cap.
        max: usize,
    },
}

impl std::fmt::Display for Limit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Limit::Fuel { budget } => write!(f, "{OUT_OF_FUEL}: the budget of {budget} ran out"),
            Limit::Memory { bytes } => {
                write!(f, "out of memory: the cap of {bytes} bytes was reached")
            }
            Limit::Commands { max } => {
                write!(
                    f,
                    "too many commands: the cap of {max} commands was reached"
                )
            }
        }
    }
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
/// value in Rust and compares it with `Value` equality. Until ADR-025 settles
/// string escapes, `(is (= ...))` compares raw text literals while `signature?`
/// and `refused?` decode escapes.
///
/// A `deftest` passes only when it records at least one assertion: an
/// answered `is`, `signature?`, `refused?`, `runtime-error?` or `fails?`, or a
/// `with-commands` block that ran. One that finishes
/// having checked nothing, such as one that only issues commands or calls
/// a macro that never asserts, fails with [`FailureKind::NoAssertion`].
///
/// `(signature? "(int) -> text" name)` passes when the public boundary-typed
/// function `name` of the spec module displays exactly that signature, after
/// trimming; `name` is read as a symbol and never evaluated.
/// `(refused? "<diagnostic text>" "<source>")` declares `<source>` as a fresh
/// module with the spec dialect, its confined `include` loader included, and
/// passes when declaration fails with a diagnostic message containing the
/// expected text. The spec dialect reserves the runner's names (see
/// Reserved names below), so a `<source>` that defines or binds one is
/// refused for that reason, with a diagnostic saying the name is reserved.
/// Both arguments of each must be text literals; the runner
/// decodes their `\"`, `\\`, `\n`, `\r` and `\t` escapes and rejects anything
/// else, and empty diagnostic text, as [`FailureKind::NotLiteral`].
///
/// `(runtime-error? "<message text>" expr)` may appear only directly in a
/// `deftest`, or directly in a `testing` or `with-fuel` block that is itself
/// direct, with no `let`, `fn`, branch, call or other macro in between. The
/// runner lifts `expr`
/// into its own function, declared after the spec module's own definitions
/// under a generated name that no symbol in the spec file, its included
/// fixtures or the dialect's preludes uses, so it sees them but no `let`
/// locals, and calls it with what is left of the `deftest`'s budget (see
/// Limits below). It passes
/// when the call ends in a runtime error (a `CallError::Body`) whose message
/// contains the expected text. When the expected text contains `out of fuel`,
/// running out of the fuel of an enclosing `with-fuel` counts as a runtime
/// error with the message `out of fuel: the budget of <n> ran out`, so
/// `(with-fuel 1000 (runtime-error? "out of fuel" expr))` asserts that `expr`
/// needs more than what is left of 1000; with any other expected text, such as
/// `"budget"`, running that budget out fails it as
/// [`FailureKind::NoRuntimeError`]. Running out of the `deftest`'s own
/// fuel or memory stops the `deftest` with [`FailureKind::LimitExceeded`]
/// instead, never a pass. Returning a value, suspending on any command, or
/// stopping for another reason (an IO failure) fails it as
/// [`FailureKind::NoRuntimeError`]; an expression that does not declare there
/// fails as [`FailureKind::NotLifted`]. Every `runtime-error?` written anywhere
/// else, including code that never runs, helpers and macro templates, in the
/// spec file or any fixture it includes directly or through other fixtures,
/// is reported as [`FailureKind::Misplaced`] from the source before anything
/// runs: inside a `deftest` it fails that `deftest` without running it,
/// outside one it goes to [`FileReport::failures`] with the file it is in.
/// Such a form evaluates `expr` in place and never lifts it.
///
/// `(fails? "<failure text>" expr)` runs the action `expr`, an `(io T)` value,
/// under `io/catch` where it is written, so it works anywhere `is` does,
/// including `let` bodies and callbacks. It passes when the action fails with
/// a failure equal to the expected text literal, which the runner builds in
/// Rust as for `(is (= <literal> expr))`, escapes included. The failure may
/// come from `io/fail` anywhere in the action, including helpers and `io/then`
/// callbacks, or from a host command journaled as failed. A different failure
/// fails it as [`FailureKind::Mismatch`], success as [`FailureKind::NoFailure`],
/// and a non-text literal as [`FailureKind::NotLiteral`]. A runtime error in
/// the action ends the `deftest` as a [`FailureKind::Error`]. Because `fails?`
/// defers `expr` inside `io/then` under its own `io/catch`, failures awaited
/// with `!` inside a direct-style `^(io T)` helper are caught as expected.
///
/// `(with-commands [(post "u" "hi") 200 (lookup "k") nil ...] body ...)` is a
/// scripted journal: it runs `body` and answers the host commands it issues
/// from the script, which klisp never evaluates; the runner reads its source
/// text. The script is a vector of pairs: a call naming a command the host
/// dialect declares, with literal arguments of its declared parameter count and
/// types, then the answer, either a literal of the command's declared result
/// type or `(fail "<text>")`, which fails the command with that text so
/// `fails?` and `io/catch` see it (text until ADR-022 makes failures typed).
/// For a command declared with an option result, `nil` answers absent,
/// `(some <literal>)` answers present (and nests for option-of-option or
/// options inside tuples and records), and any other literal is wrapped as
/// `(some <literal>)`. Literals are built in Rust as for
/// `(is (= <literal> expr))`, so text escapes stay raw on both sides. The body must issue exactly the scripted commands in order, compared
/// by name and argument values; the runner's own `spec/` commands, from
/// assertions inside the body, never count. The form returns the body's last
/// value. A different or extra command stops the `deftest` with
/// [`FailureKind::ScriptMismatch`] at the first differing index, showing both
/// commands. A script never outlives its block: when the body returns, or is
/// left by a failure that is caught outside the block, the script closes, and
/// a scripted command not yet issued is reported the same way as missing while
/// the `deftest` goes on; a later command is no longer answered by it. A
/// script that is not command and literal pairs, or whose arguments do not fit
/// the declared parameters, fails as [`FailureKind::NotLiteral`], a name the
/// host dialect does not declare as [`FailureKind::UnknownCommand`] (a `spec/`
/// name is refused before anything runs, see Reserved names below), and an
/// answer outside the declared result
/// type as [`FailureKind::AnswerType`]; each stops the `deftest` before the
/// body runs. `with-commands` works anywhere `is` does, including `testing`,
/// `let` and callbacks, and several may run in sequence; one nested inside
/// another's body stops the `deftest` with a [`FailureKind::Error`], as does a
/// script still open when the `deftest` returns. A host command issued outside
/// any `with-commands` or `with-stubs` still stops the `deftest` as unanswered.
///
/// `(with-stubs {post (fn [u b] 200) ...} body ...)` runs `body` and answers
/// every call of each named command, any number of times in any order, by
/// calling its stub with the command's arguments. The map's keys name commands
/// the host dialect declares (with the `pipe` feature, also pipe sources); each
/// value is a function expression the runner lifts into its own function in the
/// spec module, as for `runtime-error?`, so it sees module definitions but no
/// `let` locals, and calls it with what is left of the `deftest`'s budget,
/// charging the fuel it spends to the `deftest` and to every open `with-fuel`;
/// a stub that runs a budget out stops the `deftest` with
/// [`FailureKind::LimitExceeded`] naming that budget. So that a
/// stub never sees a local binding, which its lifted function would silently
/// resolve to a module definition of the same name, `with-stubs` may sit only
/// directly in a `deftest`, or directly in a `testing`, `with-commands`,
/// `with-stubs` or `with-fuel` block that is itself direct; these forms bind no
/// names. Written
/// anywhere else (inside `let`, `fn`, `match`, `loop`, `is`, a user macro call,
/// a helper function, a fixture or a macro template) it is reported as
/// [`FailureKind::Misplaced`] before anything runs, as for `runtime-error?`. A
/// `with-stubs` that a macro or a fixture produces at run time, which the
/// source walk cannot see, stops the `deftest` with a [`FailureKind::Error`]
/// at the `deftest`'s line: the runner opens a block only when it matches,
/// by line and stubs text, a block written directly in that same `deftest`,
/// and each written block opens once, so a macro-made block cannot borrow
/// the identity of a written one, in its own `deftest` or another.
/// `runtime-error?` stays misplaced inside a
/// `with-stubs` or `with-commands` body. A stub returns
/// the command's declared result type, `nil` or `(some x)` for an option
/// result, or for a pipe source a list of the declared element type. klisp
/// type-checks each stub against that type when the block opens; a stub that
/// does not declare fails as [`FailureKind::StubRefused`], an undeclared name
/// as [`FailureKind::UnknownCommand`], and stubs that are not a map
/// keyed by names, or naming one twice, as [`FailureKind::NotLiteral`]; each
/// stops the `deftest`
/// before the body runs. A stub that ends in a runtime error fails its command
/// with that message, so `fails?` and `io/catch` see it. Blocks nest: the
/// innermost stub for a name answers it. A stubbed name is always answered by
/// its stub, even inside a `with-commands` that scripts it, where that step is
/// then reported missing with [`FailureKind::ScriptMismatch`]'s `stubbed` set;
/// other commands still go to the script. Stubs never outlive their block:
/// once the body returns, its stubs no longer answer.
///
/// With the `pipe` feature the runner is the pipe host: a pipe terminal the
/// body awaits runs to its result on `klisp-lazyflow` with its default
/// `PipeLimits`, [`DEFAULT_MEMORY_BYTES`] as their memory cap, and the active
/// `deftest` or `with-fuel` fuel grant as their total pipe fuel cap. Its pipe
/// sources and the commands its stage callbacks issue
/// answered by the stubs in effect, and a failed pipe fails the terminal so
/// `fails?` and `io/catch` see it. A pipe source or a stage command no stub
/// answers, including assertions inside stage callbacks, stops the `deftest`
/// with a [`FailureKind::Error`]. Stage callbacks are bounded by the active
/// fuel grant (so `with-fuel` caps stage work), though lazyflow does not
/// report what a terminal spent back to the `deftest` meter: a pipe limit
/// (`pipe budget exceeded: ...`) fails the terminal, which `fails?` and
/// `io/catch` can catch. The stubs answering a pipe's sources and
/// stage commands spend the `deftest`'s fuel as anywhere else, and running
/// that out stops the `deftest`.
///
/// Limits: each `deftest` has one fuel budget of [`DEFAULT_SPEC_FUEL`] and one
/// memory cap of [`DEFAULT_MEMORY_BYTES`], shared by its own steps, its stub
/// calls and its `runtime-error?` lifts, and may issue at most
/// [`MAX_COMMANDS`] commands. Fuel bounds klisp's work; the command cap bounds
/// the runner's, since every command grows the journal the runner keeps in
/// Rust and checks again at each step, which fuel does not see: a step costs
/// time that grows with the journal's length, and the cap may rise once that
/// cost is linear. A `deftest`
/// that runs out of any of them stops with [`FailureKind::LimitExceeded`] and
/// never passes. `(with-fuel n body ...)` runs `body` with at most `n` more
/// fuel, counted from where the block opens and still within every enclosing
/// budget; `n` must be a positive int literal no larger than the enclosing
/// budget's size (the `deftest`'s, or the enclosing `with-fuel`'s), or the
/// `deftest` stops before the body runs with [`FailureKind::NotLiteral`] or
/// [`FailureKind::Error`]. Running a `with-fuel` budget out stops the
/// `deftest` with [`FailureKind::LimitExceeded`] at the `with-fuel`'s line,
/// except inside a `runtime-error?` directly in it, which matches it as text
/// when its expected text contains `out of fuel` and fails as
/// [`FailureKind::NoRuntimeError`] otherwise.
/// A lift is charged to the `deftest`'s budget only, so a lift that runs a
/// `with-fuel` out leaves the rest of that block its fuel. `with-fuel` binds no
/// names and works anywhere `is` does, including `let` and callbacks; the
/// enclosing budget comes back when the body returns or is left by a failure
/// caught outside the block.
///
/// `(include "path")` in a spec file reads `path` relative to `dir` and refuses
/// anything outside it, replacing any loader `dialect` has. Included fixture
/// files that do not end in `.spec.klisp` are not run as specs. A `deftest`
/// produced by a macro, or one that compiles to no deftest function, is
/// reported as a [`FailureKind::Error`].
///
/// Reserved names: the runner is the oracle only while the assertions it
/// answers are its own. Its dialect therefore reserves, through
/// [`klisp::Dialect::reserve_names`], every name the spec prelude
/// defines or its templates call (`deftest`, `testing`, `is`, `signature?`,
/// `refused?`, `runtime-error?`, `fails?`, `with-commands`, `with-stubs`,
/// `with-fuel`, and `let`, `fn`, `def`, `!`, `some`, `io/catch`, `io/then`,
/// `io/done`, `io/fail`, `io/map`, `syntax/text`, `syntax/line`) together
/// with the `spec/` names its templates call. klisp itself then refuses a
/// spec file whose source, or a fixture it includes, defines or binds one,
/// written or produced by a macro: as the name of a `defsyntax`, `def`,
/// `defn` or `deftest`, a `deftype` or `defdata` type or constructor, a
/// `let` or `loop` local, a `fn` parameter or a `match` pattern variable,
/// wherever klisp lowers that form as code. That includes a binder a user
/// macro's template introduces itself, which hygiene would otherwise
/// rename out of sight: it is refused at the template's line (or the call line
/// for binders reaching lowering through another macro) when the
/// macro is used. Only the spec prelude's own templates are exempt. The file is
/// [`Outcome::Refused`] with klisp's diagnostic, which names the reserved
/// name, the file and the line, and none of its `deftest`s runs. Calling a
/// reserved name, or passing it as a value as in `(io/then a io/done)`,
/// stays allowed: no definition or binding can give it another meaning. The
/// list is read from the spec prelude itself. Names that only contain a
/// reserved word, such as `is-even`, are not reserved.
///
/// Any `spec/` name written anywhere in a spec file or a fixture it
/// includes (the runner's own commands and macros, which only the spec
/// prelude may write) is refused as well, read from the source before
/// anything runs, as is a `defdata` whose constructors land in `spec/`.
/// Macros cannot make a new `spec/` name, so a `spec/` call the module
/// makes is always written somewhere. Each goes to [`FileReport::failures`]
/// as [`FailureKind::Reserved`] with the file and line it is written at,
/// and no `deftest` of that spec file runs: each fails with a
/// [`FailureKind::Error`] starting `not run: `.
///
/// Features: a spec file whose first form is `(requires pipe)` needs the
/// runner's `pipe` feature. A runner built without it reads that form before
/// declaring anything and reports the file as [`Outcome::Skipped`], each
/// `deftest` written at its top level as [`TestOutcome::Skipped`], and the
/// harness lists those as ignored, never failed. With the feature, the
/// runner removes the form, keeping every line and column of the rest, and
/// runs the file as any other. `pipe` is the only name accepted, since every
/// other feature a spec needs is always on. A `requires` naming anything
/// else, or written anywhere but as the spec file's first form (a second
/// one, one after another form, one inside a `deftest`, a macro template or
/// a fixture; `'...` quoted forms are not calls), makes the file
/// [`Outcome::Refused`] with the runner's message at each such form, on
/// every build. A file that uses pipes without `(requires pipe)` is refused
/// by klisp on a runner built without the feature, and so fails.
///
/// # Errors
///
/// Returns an IO error when `dir` or a file under it cannot be read.
pub(crate) struct PreparedFile {
    pub(crate) path: PathBuf,
    pub(crate) outcome: Outcome,
    pub(crate) tests: Vec<deftest::PreparedTest>,
    pub(crate) failures: Vec<FileFailure>,
}

pub(crate) fn prepare_dir(dialect: &Dialect, dir: &Path) -> io::Result<Vec<PreparedFile>> {
    let mut paths = Vec::new();
    find_spec_files(dir, &mut paths)?;
    paths.sort();
    let root = dir.to_path_buf();
    let max_bytes = dialect.source_limits().max_bytes;
    let spec_dialect = deftest::spec_dialect(dialect)
        .with_loader(move |name| read_confined_file(&root, name, max_bytes));
    let fixture = |name: &str| read_confined_file(dir, name, max_bytes);
    paths
        .into_iter()
        .map(|path| prepare_spec_file(&spec_dialect, dir, path, &fixture))
        .collect()
}

pub fn run(dialect: &Dialect, dir: impl AsRef<Path>) -> io::Result<Report> {
    let files = prepare_dir(dialect, dir.as_ref())?
        .into_iter()
        .map(|prepared| FileReport {
            path: prepared.path,
            outcome: prepared.outcome,
            tests: prepared
                .tests
                .into_iter()
                .map(deftest::PreparedTest::run)
                .collect(),
            failures: prepared.failures,
        })
        .collect();
    Ok(Report { files })
}

const SPEC_SUFFIX: &str = ".spec.klisp";

fn find_spec_files(dir: &Path, found: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        let path = entry.path();
        if file_type.is_dir() {
            find_spec_files(&path, found)?;
        } else if file_type.is_file() && is_spec_file(&path) {
            found.push(path);
        }
    }
    Ok(())
}

fn is_spec_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.len() > SPEC_SUFFIX.len() && name.ends_with(SPEC_SUFFIX))
}

fn prepare_spec_file(
    dialect: &Dialect,
    dir: &Path,
    path: PathBuf,
    fixture: &dyn Fn(&str) -> Result<String, String>,
) -> io::Result<PreparedFile> {
    let source = std::fs::read_to_string(&path)?;
    let relative = path.strip_prefix(dir).unwrap_or(&path).to_path_buf();
    let name = module_name(&relative);
    let closure = Closure::load(&name, &source, dialect.source_limits(), fixture);
    let (outcome, tests, failures) =
        match requires::requirement(&closure, &source, dialect.source_limits()) {
            Err(refusal) => (Outcome::Refused(refusal), Vec::new(), Vec::new()),
            Ok(Requirement {
                missing: Some(feature),
                ..
            }) => (
                Outcome::Skipped(feature),
                deftest::skipped(&closure)
                    .into_iter()
                    .map(deftest::PreparedTest::Immediate)
                    .collect(),
                Vec::new(),
            ),
            Ok(Requirement { source: body, .. }) => {
                declare_and_prepare(dialect, &name, &body, &closure)
            }
        };
    Ok(PreparedFile {
        path: relative,
        outcome,
        tests,
        failures,
    })
}

fn declare_and_prepare(
    dialect: &Dialect,
    name: &str,
    source: &str,
    closure: &Closure,
) -> (Outcome, Vec<deftest::PreparedTest>, Vec<FileFailure>) {
    match klisp::declare_module(dialect, name, source) {
        Ok(module) => {
            let functions = module
                .into_functions()
                .into_iter()
                .map(|(name, function)| (name, Arc::new(function)))
                .collect();
            let (tests, failures) =
                deftest::prepare_deftests(dialect, name, functions, source, closure);
            (Outcome::Declared, tests, failures)
        }
        Err(diagnostic) => (
            Outcome::Refused(diagnostic.render(name, source)),
            Vec::new(),
            Vec::new(),
        ),
    }
}

pub(crate) fn declare_and_run(
    dialect: &Dialect,
    name: &str,
    source: &str,
    closure: &Closure,
) -> (Outcome, Vec<TestReport>, Vec<FileFailure>) {
    let (outcome, prepared, failures) = declare_and_prepare(dialect, name, source, closure);
    let tests = prepared
        .into_iter()
        .map(deftest::PreparedTest::run)
        .collect();
    (outcome, tests, failures)
}

pub(crate) fn module_name(relative: &Path) -> String {
    relative
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}
