---
id: ADR-005
title: IO combinators, recoverable errors and applicative command batching
status: implemented
date: 2026-11-30
status_date: 2026-11-30
summary: Add io/map, io/all, io/both, io/fail, io/catch, journal failure outcomes and parallel step_batch
depends_on: [ADR-001, ADR-002]
supersedes: []
superseded_by: []
---

# ADR-005: IO combinators, recoverable errors and applicative command batching

## Context

ADR-001 introduced `(io T)` with two primitives (`io/done`, `io/then`) and
single-command journaled stepping (`CompiledFn::step`), and ADR-002 added the
`io/do` macro to `prelude/standard.klisp`. Two gaps remain when comparing
klisp's `(io T)` against effect systems such as ZIO:

1. **No functor, list-traversal or error combinators.** Transforming a result
   requires wrapping `io/then` and `io/done` around a closure; a list of
   commands `(list (io T))` cannot be sequenced into `(io (list T))` without
   recursion; and neither user code nor host commands have a recoverable error
   channel inside `(io T)`.
2. **Sequential-only stepping.** Because `io/then` hides subsequent commands
   inside a closure `(fn [x] ...)`, the host can only discover one command per
   `step` call even when two or more commands do not depend on each other's
   results.

At the same time, PRD-001 R7 requires that stored v1 journals remain readable
 across all `0.x` releases, and existing `CompiledFn::step` callers rely on
one-command-at-a-time stepping.

## Decision

1. **Functor and traversal combinators (`io/map`, `io/all`).**
   - `(io/map f m) : (io B)` when `f : (fn (A) B)` and `m : (io A)`.
     `io/map` is both a built-in function (available without the `macros`
     feature) and re-exported in `prelude/standard.klisp`.
   - `(io/all ms) : (io (list A))` when `ms : (list (io A))`. Evaluates to an
     `IoVal::All(Vec<Arc<IoVal>>)` node that collects each element's result in
     list order into a `Value::List`.
2. **Recoverable IO failure channel (`io/fail`, `io/catch`, journal errors).**
   - `(io/fail msg) : (io A)` when `msg : text` constructs `IoVal::Fail(text)`.
   - `(io/catch m handler) : (io A)` when `m : (io A)` and
     `handler : (fn (text) (io A))` intercepts any `IoVal::Fail` or host-recorded
     command error from `m` and passes the error text to `handler`.
   - `Journal::push_error(command, args, error_text)` records a failed command
     outcome (`JournalEntry { command, args, result, error: Option<String> }` or
     outcome enum). In the v1 text format, successful entries serialize as
     `{:command ... :args [...] :result <val>}` (unchanged, preserving full v1
     corpus compatibility) and failed entries serialize as
     `{:command ... :args [...] :error "reason"}`.
   - Uncaught IO failures surface at the top of `step` as
     `CallError::IoError(String)`.
3. **Applicative batching (`io/both` and `CompiledFn::step_batch`).**
   - `(io/both a b) : (io (list A))` when `a : (io A)` and `b : (io A)`
     combines two independent IO values into a two-element list, represented
     with `IoVal::All`.
   - `CompiledFn::step` remains sequential: when it encounters `IoVal::All`, it
     steps each branch left-to-right one command at a time.
   - `CompiledFn::step_batch(args, journal, limits) -> BatchStepOutcome` returns
     `BatchStepResult::Done(Value)` or
     `BatchStepResult::Commands(Vec<IndexedCommand>)`, collecting every frontier
     `IoVal::Command` across ready branches of `IoVal::All` that is not yet in
     `journal` (bounded by `max_steps`). The host can execute the frontier
     commands concurrently, append their results to `journal` in index order,
     and call `step_batch` again.

### Rejected alternatives

- **`io/map` only in `prelude/standard.klisp`**: callers compiling with
  `--features io` without `macros` would lack `io/map`.
- **Two-parameter `(io E A)` type for errors**: forces every pure or single-error
  signature and hint (`^(io _)`) to carry an extra error type parameter, breaking
  ADR-001's `Signature` contract.
- **General `(result T E)` value type across the whole language**: widens the
  non-IO type checker, pattern matcher and boundary types when only IO recovery
  was requested.
- **Replacing `StepResult::Command` with a batch in `CompiledFn::step`**: breaks
  existing single-step callers and ADR-001's measurement gates; adding
  `step_batch` alongside `step` keeps both sequential and parallel host drivers
  clean.
- **Bumping the journal format to `:version 2` for command errors**: adding an
  optional `:error` key on entries keeps existing `:version 1` journals 100%
  compatible in both directions for successful entries.

## Consequences

- Hosts that drive IO sequentially keep calling `step` or `step_cached` with no
  code changes; hosts that want parallel execution of `io/both` or `io/all`
  frontiers call `step_batch`.
- Command failures recorded in the journal via `push_error` are replay-safe and
  participate in the same command/argument divergence checks as `push`.

## Measurement plan

Run from the klisp repository root. A `cargo test <filter>` gate passes only if
it runs at least one test.

- **Combinators**: `cargo test --features io io_combinators` verifies `io/map`
  and `io/all` type inference and stepping over empty and non-empty command
  lists.
- **Recoverable errors**: `cargo test --features io io_error_channel` verifies
  `io/fail`, `io/catch` recovery, uncaught `CallError::IoError`, and
  `Journal::push_error` round-tripping through `to_text`/`from_text` while
  keeping `journal_corpus_v1` green.
- **Applicative batching**: `cargo test --features io io_applicative_batch`
  verifies `io/both` and `io/all` emitting frontier command batches in a single
  `step_batch` call and completing once all batch entries are journaled.

## Tasks

- [x] T1: Add `io/map` and `io/all` builtins, type rules, and `IoVal::All` sequential evaluation.
- [x] T2: Add `io/fail`, `io/catch`, `Journal::push_error`, `:error` journal serialization, and `CallError::IoError`.
- [x] T3: Add `io/both`, `BatchStepResult`, and `CompiledFn::step_batch` frontier command batching.
- [x] G1: Verify `io_combinators`, `io_error_channel`, `io_applicative_batch`, and `journal_corpus_v1` under `cargo test --features io,macros`.
