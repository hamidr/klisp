---
id: PRD-001
title: klisp, an embeddable Clojure-like Lisp for Rust hosts
status: accepted
date: 2026-11-24
status_date: 2026-11-27
summary: An embeddable Clojure-like Lisp for Rust: static types, pure by default, IO only through the host
depends_on: []
supersedes: []
superseded_by: []
phases_total: 4
phases_done: 4
---

# PRD-001: klisp, an embeddable Clojure-like Lisp for Rust hosts

## Problem

klisp is an embeddable, Clojure-like Lisp for Rust programs: Clojure's
reader syntax (vectors, maps, sets, keywords, `^` hints), its core form
names where the meaning matches (`fn`, `let`, `if`, `cond`, `def`) and its
idioms, over semantics of its own. It departs from Clojure on purpose:
static inferred types (`(if x 1 "a")` is an error), `nil` only where a type
is optional, strict evaluation, pattern macros rather than `defmacro`, and
no IO except as values the host performs. Existing Clojure code is not
expected to run unchanged.

A Rust program that lets its users write small functions (a scoring rule, a
validation, a reaction to an event) has poor choices today. A general
embedded language (Lua, Rhai, a JavaScript engine) runs untyped code that
can do anything, so the host cannot tell before running it whether a
function returns what the host expects, or whether it will touch the network
or loop forever. Writing a language from scratch costs months.

The hurt is sharpest where the host reorders, repeats or replays user code,
as a database does when it plans a query or retries a commit. There, a
function that performs IO while it runs sends twice, or for a result that is
then thrown away.

An earlier internal function language (a typed core forked from BLisp 0.4.7,
read with `clojure-reader`) was typed and pure, but it was welded to a single
host's vocabulary, had no way to express IO, and could not be reused or
published.

## Prior art

- **Starlark (`starlark-rust`)**: deterministic and hermetic, but
  dynamically typed; type mistakes surface when code runs.
- **Gluon**: statically typed with Hindley-Milner inference, and models IO
  as a monad, but its runtime performs that IO while evaluating, so a host
  that replays evaluation repeats it.
- **Rhai**: sandboxed with operation limits, but dynamically typed and able
  to call any registered function directly.
- **Steel and Ketos**: embeddable Lisps in Rust, Scheme-flavored and
  dynamically typed.
- **SCI (behind babashka)**: an embeddable Clojure interpreter, but on the
  JVM or GraalVM rather than in Rust, and dynamically typed.

klisp's difference is the combination: Clojure's syntax in Rust, inferred
static types, IO that only
ever exists as an inert value the host performs and replays safely, and a
feature set each host compiles to its own needs.

## Users

- **Rust hosts embedding user-defined logic**, which choose the features
  they allow via Cargo features and optional adapter layers.
- **Authors of embedded functions**, who write short functions and want
  errors that name the line and the cause.

## Success metrics

- The crate test suite passes across all feature combinations, with
  host-specific policy and vocabulary kept outside klisp.
- Host applications build on klisp as a standalone dependency with zero
  host-specific coupling in klisp's source.
- The README's first example declares and calls a typed function with no
  host-specific setup, and runs as a doc test under `cargo test --doc`.
- Type and purity errors appear when a function is declared, never when it
  runs; the errors a call can still raise (division by zero, overflow,
  budgets, journal mismatches) are named variants, each bounded.
- A journal written by one release resumes under any later release of the
  same major version (a stored-journal corpus test per release).
- No user function performs IO: replaying a step performs nothing and
  issues the same command with the same idempotency key, so a host that
  honors the key never sends twice.
- Every call and every declaration is bounded: running out of budget is an
  error, never a hang or an exhausted memory.
- `cargo publish --dry-run` passes, and the declared minimum Rust version
  builds.

## Scope

In scope:

- The core language: typed inference, strict evaluation,
  the built-ins, fuel and cancellation, line-and-column diagnostics.
- Host-defined function kinds and user macros, a standard prelude, and
  sharing source between files.
- IO expressed as values that only the host performs, with a way for the
  host to resume a function with IO results.
- Modules holding several functions that call each other.
- Hosts choosing which of these features they compile in.
- Packaging as an MIT library crate named `klisp` in its own repository,
  with a REPL as a Cargo example (`cargo run --example repl`) and a Nix dev
  shell that plain `cargo` users do not need.

Out of scope:

- A command-line tool or installable binary: klisp is a library only.
- When a host runs IO relative to its own transactions, and what delivery
  guarantee it gives; those are host decisions.
- Nominal or algebraic user-defined types (`defrecord`, sum types).
- Procedural (code-running) macros, lazy evaluation, and effect types.
- A compiler or JIT; the evaluator stays an interpreter.
- A standard library of IO commands (HTTP, files); hosts register their
  own.
- Publishing to crates.io; the maintainer does that by hand.

## Requirements

- **R1** A host declares a function from source and learns its inferred
  signature, or a diagnostic naming the line, column and cause.
- **R2** A host calls a declared function with typed arguments and gets a
  value or a typed error, within the fuel and deadline it gave.
- **R3** A host defines its own function kinds (for example a predicate or
  a trigger) without changing klisp.
- **R4** A user writes, shares and includes their own macros.
- **R5** A host stores a definition so that later macro changes cannot
  silently change its meaning.
- **R6** A user function requests IO, and the host decides whether, where
  and when to perform it; the function sees each result and continues.
- **R7** A host can resume an interrupted IO chain from stored data and
  detect that a function changed under it. The stored form is klisp's own
  text (read back with the existing reader), carries a format version, and
  stays readable by every later release of the same major version.
- **R8** A user groups related functions in one source; the host can call
  those whose types it understands.
- **R9** A host compiles in only the features it uses, and refuses the
  forms it does not allow.
- **R10** Anyone can build and test klisp with plain `cargo`.
- **R11** Declaring untrusted source cannot read the host's files: without
  a loader the host supplies, `include` is refused. The file loader is a
  non-default `fs-loader` Cargo feature (the REPL enables it) and reads
  only below a root directory, with no `..` escape.
- **R12** Untrusted source cannot exhaust the host: no `unsafe` code; the
  source size and nesting caps hold across all included sources together;
  calls run under fuel, call-depth and memory budgets; declarations run under
  the `TypeLimits` node budget (bounding type-arena growth and expanded tree
  nodes copied out for public signatures, module exports and artifact
  signatures); diagnostics never quote text from a source the declaring user
  did not write.
- **R13** A Clojure user recognizes the language: built-in names follow
  Clojure's (`nil?`, `float`) wherever klisp's meaning matches Clojure's,
  and every intended departure is documented in one place.
- **R14** Diagnostics and REPL output carry their meaning in plain text
  alone: no colour-only signal, ASCII only, and every caret line follows a
  sentence naming the line, column and cause.

## Phases

Each phase depends only on the ones before it.

1. **Standalone core.** Extract the language core as klisp: MIT license, own
   repository, toolchain, measured MSRV, host-neutral vocabulary, and the Cargo
   feature scaffold; the existing tests pass. Covers R1, R2, R9, R10.
   Decisions in
   [ADR-004](../architecture/ADR-004-standalone-crate-and-feature-selection.md).
2. **IO as values.** Commands registered by the host, IO values, resumable
   chains with their limits, and the stored journal form. Covers R6, R7.
   Decisions in
   [ADR-001](../architecture/ADR-001-io-as-values-with-journal-steps.md).
3. **Macros and kinds.** User macros, function kinds as macros, the
   standard prelude (`pred`, `action`, `io/do`), and `include` sharing
   macros. Covers R3, R4, R5. Decisions in
   [ADR-002](../architecture/ADR-002-pattern-macros-and-function-kinds.md)
   and the include part of
   [ADR-003](../architecture/ADR-003-modules-def-and-include.md); R11 and
   R12 hold from this phase on.
4. **Modules.** Several functions per source, calls between
   them, visibility, `include` sharing functions. Covers R8. Decisions in
   ADR-003.

## Decisions on earlier open questions

- **Version policy**: start at `0.1.0` and stay on `0.x` while the initial
  host API settles.
- **First crates.io release**: cut once all four phases are verified.
- **User-facing documentation**: `README.md` (with a doc-tested example)
  and rustdoc.

## Open questions

- Performance requirement: per-call and declare cost, and replay cost of a
  16-command chain, against a host's measured per-call budget.
- Thread safety and cross-machine determinism: whether compiled functions
  must stay `Send + Sync` (true today, `call_tests.rs:228`) and evaluation
  identical across platforms, which replay after a failover relies on.
