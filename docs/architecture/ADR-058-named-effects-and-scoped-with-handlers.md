---
id: ADR-058
title: Named effects (defeffect), scoped with handlers, and core when/for
status: proposed
date: 2026-12-30
status_date: 2026-12-30
summary: Add Lisp-native defeffect interfaces, scoped one-shot with handler maps, and core when/for macros
depends_on: [ADR-038, ADR-045, ADR-054, ADR-057]
supersedes: []
superseded_by: []
---

# ADR-058: Named effects (`defeffect`), scoped `with` handlers, and core `when`/`for`

## Context

`klisp` already tracks host-defined IO capability tags in row-polymorphic effect rows (`ArenaEffectRow` at `src/types.rs:577`, ADR-054), supports compile-time literal-specialized host commands (`Dialect::specialized_command` at `src/lib.rs:435`, ADR-045), enforces capability allowlists via `SignatureContract` (`src/contract.rs:153`, ADR-038), and links effectful externs via `Linker` (ADR-057). Today, however, hosts register capability tags (`Dialect::io_capability` at `src/lib.rs:593`) separately from commands (`Dialect::command` at `src/lib.rs:423`, `CommandSig` at `src/io.rs:1075`), effects can only be handled externally by the Rust host through `StepResult` (`src/io.rs:1378`), and common effect-friendly control-flow macros (`when`, `for`) are absent from `prelude/core.klisp` (79 lines).

## Demand

- **Evidence:**
  - `src/lib.rs:423,435,593` splits effect declaration across three unrelated builder calls (`io_capability`, `command`, `specialized_command`) with no grouped interface naming an effect and its operations.
  - `src/io.rs:1378` (`StepResult`) is the sole handler boundary; `klisp` has no in-language handler form, so scripts cannot mock, intercept, or locally discharge effects in pure unit tests or dry-run combinators.
  - `prelude/core.klisp` omits `when` and `for`, forcing embedders (such as database hosts) to duplicate host-prefixed macros (`tx/when`, `tx/for`, `trigger/when`, `trigger/for`) in custom preludes.
- **Cost of leaving unmet:** Embedders maintain fragmented command/capability registrations and duplicated control-flow preludes, and users cannot test or compose effectful `klisp` functions without spinning up the full host runtime.

## Objective

Provide a Lisp-native named effect model (`defeffect` + `Dialect::effect`), scoped one-shot `(with {op (fn ...)} body)` handlers that discharge handled effects from the inferred `! #{...}` effect row, and `when`/`for` in `prelude/core.klisp`, while preserving 100% compatibility with `StepResult` host handlers, `Dialect::specialized_command`, and ADR-054 capability rows.

Reaching this objective satisfies the Demand by unifying capability tags and operations into one construct, enabling pure in-language mocking and effect discharge via `with`, and eliminating per-host control-flow prelude duplication.

## Decision

1. **Lisp-native `defeffect` and `Dialect::effect` builder:**
   - Group a capability tag and its operations into one named interface using `klisp`'s existing `^ret [params]` shape (no `->` arrows):
     ```lisp
     (defeffect db/read
       (fetch    ^(option record) [^text pred ^record key])
       (query    ^(list record)   [^text q ^record params])
       (has-node ^bool            [^text name]))
     ```
   - Mirror this in Rust via `Dialect::effect("db/read", |e| e.op(...).specialized_op(...))`, automatically registering `"db/read"` in `dialect_io_caps` and attaching `"db/read"` to every operation in the group.
   - Operations are callable by bare name (`(fetch ...)`) when unambiguous or qualified (`(db/read/fetch ...)`) when disambiguation is needed; specialized operations keep ADR-045 compile-time literal resolution.
2. **Scoped one-shot `(with {op (fn ...)} body)` handlers:**
   - Introduce a single Lisp-native handler form `(with {op-name (fn [args...] expr) ...} body...)` using ordinary `{}` handler maps and `(fn ...)` closures (no `handle` or `resume` keywords):
     ```lisp
     (with {db/read/fetch  (fn [_ _] (some {:_id 1 :balance 50}))
            db/write/patch (fn [_ _] unit)}
       (debit "alice" 100))
     ```
   - **Tail-resumptive semantics:** for normal operations, the handler `fn`'s return value is returned directly to the operation call site (one-shot, no delimited continuation capture, zero VM stack-copying overhead).
   - **Effect discharge in the typer:** when every operation of effect `E` referenced inside `body` is covered by the `with` map, `E` is removed from the expression's inferred `! #{...}` effect row, and any effects performed by the handler closures themselves are unioned into the outer row. A fully handled `with` expression types as pure (`! #{}`).
   - **Host interop:** operations not intercepted by an enclosing `with` frame continue stepping to the Rust host via `StepResult` unchanged.
3. **Promote `when` and `for` to `prelude/core.klisp`:**
   - Add `(when cond body...)` and `(for [x xs] body...)` to `prelude/core.klisp` as effect-polymorphic macros over `if`, `do`, and `fold`, so every embedder shares one control-flow vocabulary.
4. **Backward compatibility:**
   - Existing `Dialect::io_capability`, `Dialect::command`, `Dialect::specialized_command`, `! #{...}` `defsig` syntax, `SignatureContract`, and `StepResult` host loops remain intact and interoperate with `defeffect` and `with`.

### Rejected alternatives

- **Koka/ML-style `->` arrows and `(handle ... (resume ...))` syntax:** clashes with `klisp`'s Clojure-like `^ret [params]` metadata and `{key fn}` map conventions.
- **Multi-shot algebraic continuations:** requires heap-allocated delimited continuations in the VM and breaks deterministic fuel/journal guarantees for minimal benefit in embedded hosts.
- **Replace `StepResult` host stepping with in-language handlers only:** breaks external Rust host execution (`ScopeSession`, `Journal` replay, C ABI stepping).

## Consequences

- **Positive:** One coherent effect abstraction across host registration, type inference, and local testing; pure in-memory unit testing of effectful functions via `(with {...} ...)`; shared `when`/`for` in `CORE_PRELUDE`; zero breaking changes to existing `klisp` embedders.
- **Trade-offs:** Adds a dynamic handler-frame stack in the VM (checked on `Op::LoadCommand` dispatch before yielding `StepResult`), and requires `with` handler closures for specialized commands to type-check against the specialized call sites inside `body`.

## Measurement plan

| Gate | Command | Pass condition |
|------|---------|----------------|
| G1 effect registration & `defeffect` | `cargo test --lib effect` | `Dialect::effect` and `defeffect` register grouped capability + ops (including specialized ops) and infer `! #{...}` rows identically to ADR-054 |
| G2 `with` typing & discharge | `cargo test --lib with_handler` | Fully handled effects discharge from inferred `! #{...}` rows (typing as pure); handler-body effects propagate outward; arity/type mismatches fail at compile time |
| G3 VM dispatch & host fallback | `cargo test --lib io` | Intercepted ops invoke `with` closures with tail-resumptive return; unhandled ops yield `StepResult` to the Rust host; nested `with` scopes shadow and unwind cleanly |
| G4 core prelude & compatibility | `cargo test` | `when` and `for` work across pure and effectful bodies in `CORE_PRELUDE`; full existing `klisp` test suite and `klisp-capi` tests pass unchanged |

## Open questions

1. **Script-level `defeffect` vs host-only in v1:** Should v1 allow user scripts to declare custom `(defeffect ...)` interfaces (purely in-language effects handled by `with`), or restrict effect declaration to `Dialect::effect` on the Rust host first?
2. **Intercepting `fail` inside `with`:** Should `(with {...} ...)` also intercept `fail` via an aborting handler entry (e.g., `fail (fn [msg] ...)` exiting the `with` block), or keep `fail` handled separately via existing `or-fail` / `try-opt`?
