---
id: ADR-008
title: Direct-style IO (! and io/await) via VM delimited continuation stack snapshots
status: implementing
date: 2026-11-30
status_date: 2026-11-30
summary: Add ! and io/await direct-style IO operators backed by VM call-frame and operand stack snapshots in IoCache
depends_on: [ADR-001, ADR-002, ADR-004, ADR-005, ADR-006]
supersedes: []
superseded_by: []
---

# ADR-008: Direct-style IO (! and io/await) via VM delimited continuation stack snapshots

## Context

Under ADR-001 and ADR-005, `klisp` represents effects as inert `(io T)` values
composed with explicit CPS / monadic combinators (`io/then`, `io/map`,
`io/all`, `io/both`, `io/catch`, and the `io/do` macro in
`prelude/standard.klisp`). While keeping `(io T)` as a first-class value enables
applicative command batching (`io/both`, `io/all`) and explicit recovery
(`io/catch`), requiring monadic CPS everywhere has three drawbacks:

1. **Higher-order built-ins cannot cross IO.** Standard collection functions
   (`map`, `filter`, `fold` in `src/builtins.rs:205-245`) expect pure callbacks
   (`(fn (A) B)`, `(fn (A) bool)`, `(fn (A Acc) Acc)`). A user cannot fold or
   filter a list with a host command (`(fold (fn [uid acc] (+ acc (! (get_bal uid)))) 0 uids)`)
   without writing custom recursive `io/then` loops.
2. **Branching and nested control flow require `io/do` or `io/then` pyramids.**
   Every `if`, `cond`, `match`, or `let` that depends on a command result must
   wrap its branches in `(io/done ...)` or nested `io/do` blocks.
3. **The bytecode VM already has an explicit heap stack (`ADR-006`).**
   `Machine` in `src/eval.rs:76-88` executes on an explicit `Vec<CallFrame>`
   (`chunk_id`, `pc`, `locals`) and `Vec<Value>` operand stack with zero
   OS-stack recursion, meaning the VM can suspend and snapshot its exact
   delimited continuation whenever an awaited `(io T)` value issues a host
   command.

## Decision

1. **Direct-style `!` and `io/await` built-ins (`src/builtins.rs`, `src/typer.rs`).**
   - Under `#[cfg(feature = "io")]`, register `Builtin::IoAwait` under both `"!"`
     and `"io/await"`, with polymorphic scheme `((io 'a)) -> 'a`.
   - Keep `(io T)` as a first-class value: host commands still return `(io R)`,
     and combinators (`io/done`, `io/then`, `io/map`, `io/all`, `io/both`,
     `io/fail`, `io/catch`) remain unchanged so users can batch commands with
     `(! (io/both (cmd1 x) (cmd2 y)))` or catch failures with
     `(! (io/catch (cmd x) handler))`.
2. **Static `^(io _)` scope checking and return lifting (`src/typer.rs`, `src/bytecode.rs`).**
   - Calling `!` or `io/await` is statically permitted only inside a function
     (or module `def`) whose return is hinted `^(io _)` (including inside
     closures passed to `map`, `filter`, `fold`, or local helpers called within
     that `^(io _)` function). Using `!` or `io/await` inside a pure top-level
     function without `^(io _)` is a compile-time type error
     ("`!` / `io/await` requires a function hinted `^(io _)`").
   - Return lifting on `^(io _)` functions: when a function is hinted `^(io _)`
     and its body has inferred type `T`:
     - If `T` is already `(io A)`, its return type is `(io A)` (preserving 100%
       backwards compatibility with existing `io/done` and `io/then` functions).
     - If `T` is a non-`io` type `A`, the typechecker types the function as
       returning `(io A)` and the bytecode compiler wraps the function body's
       result in `IoVal::Done` (`Op::WrapIoDone`), so direct-style `^(io _)`
       functions do not need a trailing `(io/done ...)`.
3. **VM stack-frame execution for `map`, `filter`, `fold` and `Op::Await` (`src/bytecode.rs`, `src/eval.rs`, `src/io.rs`).**
   - Compile `(! expr)` / `(io/await expr)` to `Op::Await` (and first-class
     `Builtin::IoAwait` calls).
   - Execute higher-order collection built-ins (`map`, `filter`, `fold`) via
     resumable VM continuation frames on `Vec<CallFrame>` rather than recursive
     Rust `self.apply(...)` calls, so an `Op::Await` inside a `map`, `filter`,
     or `fold` callback can suspend and resume mid-list with zero Rust stack
     frames.
   - When `Op::Await` pops `Value::Io(io_val)`:
     - If `io_val` reduces using already-journaled entries to `IoVal::Done(v)`,
       push `v` onto the operand stack and continue execution.
     - If `io_val` reduces to an unjournaled `IoVal::Command` (or a frontier
       batch in `step_batch`), suspend the VM and yield `StepResult::Command`
       (or `BatchStepResult::Commands`).
     - If `io_val` reduces to an uncaught `IoVal::Fail(msg)`, unwind to the
       nearest active `ContFrame::Catch` or return `CallError::IoError(msg)`.
4. **Serializable VM continuation snapshots in `IoCache` (`src/io.rs`, `src/artifact.rs`).**
   - Extend `ContFrame` / `CachedSnapshot` in `src/io.rs` with suspended VM
     frames (`VmFrame { chunk_id, pc, locals, stack }` and active collection
     iteration state) and serialize them in `IoCache::to_text` / `from_text`.
   - Resuming via `CompiledFn::step_cached` restores the paused VM stack and
     pushes the completed `IoVal` outcome directly onto the top frame's operand
     stack in $O(1)$ without re-executing instructions before the `!` /
     `io/await` point.

### Rejected alternatives

- **Replacing `(io T)` entirely with implicit effectful command calls**: loses
  first-class `(io T)` values, breaking `io/both`, `io/all`, `io/catch`, and
  existing `ADR-001` / `ADR-005` code.
- **Desugaring `(! expr)` via a macro into `io/then`**: a syntactic macro cannot
  transform `(! ...)` inside a callback passed to `map`, `filter`, or `fold`
  without a whole-program CPS compiler pass that changes every function's type
  signature.
- **Spelling the operator only `io/await` or only `!`**: providing both `"!"`
  and `"io/await"` for `Builtin::IoAwait` gives concise Clojure-style ergonomics
  (`(! (fetch id))`) while keeping discoverable `io/*` namespace symmetry.

## Consequences

- Authors can write `^(io _)` functions in direct style using standard `let`,
  `if`, `cond`, `match`, `map`, `filter`, and `fold` with `(! cmd)` or
  `(io/await cmd)`, without nested `io/then` closures or trailing `(io/done ...)`.
- First-class `(io T)` combinators (`io/both`, `io/all`, `io/catch`) compose
  seamlessly with direct style: `(! (io/both a b))` batches `a` and `b` in
  `step_batch` and returns the 2-element result list directly into a `let`
  binding.
- `IoCache::to_text` / `from_text` snapshots remain 100% serializable as plain
  EDN text across process restarts.

## Measurement plan

Run from the klisp repository root. A `cargo test <filter>` gate passes only if
it runs at least one test.

- **Direct-style typing & purity**: `cargo test --features io io_await_typing`
  verifies `!` and `io/await` type inference (`((io 'a)) -> 'a`), automatic
  return lifting of non-`io` body expressions on `^(io _)` functions, and
  compile-time refusal of `!` / `io/await` in unhinted pure functions.
- **Direct-style execution & higher-order `map`/`filter`/`fold`**:
  `cargo test --features io io_await_eval_and_higher_order` verifies `!` and
  `io/await` inside `let`, `if`, `match`, `map`, `filter`, and `fold`, plus
  `(! (io/both ...))` under `step_batch` and `(! (io/catch ...))` recovery.
- **VM stack snapshot serialization**:
  `cargo test --features io io_await_cache_snapshot` verifies suspending a
  function mid-`fold` at `(! (cmd x))`, round-tripping `IoCache` through
  `to_text` / `from_text`, and resuming in $O(1)$ via `step_cached` to
  completion.

## Tasks

- [x] T1 Add `Builtin::IoAwait` registered as `"!"` and `"io/await"`, static `^(io _)` scope checking for `!`/`io/await`, automatic `^(io _)` return lifting for non-`io` body expressions, and `io_await_typing` tests (`src/builtins.rs`, `src/typer.rs`, `src/typing_tests.rs`).
- [x] T2 Add VM stack-frame execution for `map`, `filter`, `fold`, `Op::WrapIoDone`, and `Builtin::IoAwait` suspension and resumption in `step`, `step_cached`, and `step_batch`, plus `io_await_eval_and_higher_order` tests (`src/bytecode.rs`, `src/eval.rs`, `src/io.rs`, `src/io_tests.rs`) (after: T1).
- [ ] T3 Add suspended VM call-frame and collection-frame serialization in `IoCache::to_text` / `from_text`, user-facing `README.md` documentation for `!` and `io/await`, and `io_await_cache_snapshot` tests (`src/artifact.rs`, `src/io_tests.rs`, `README.md`) (after: T2).
- [x] G1 Run `cargo test --features io io_await_typing` and verify `!`/`io/await` typing, return lifting, and purity enforcement pass (after: T1).
- [x] G2 Run `cargo test --features io io_await_eval_and_higher_order` and verify direct-style IO across `let`/`if`/`match`/`map`/`filter`/`fold`, `io/both`, and `io/catch` pass (after: T2).
- [ ] G3 Run `cargo test --features io io_await_cache_snapshot` and verify mid-`fold` VM stack snapshot `IoCache::to_text`/`from_text` round-trip and $O(1)$ `step_cached` resumption pass (after: T3).

