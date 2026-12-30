---
id: ADR-058
title: Host-named effects (Dialect::effect), scoped with handlers, and core when/for
status: implementing
date: 2026-12-30
status_date: 2026-12-30
summary: Add host Dialect::effect interfaces, scoped one-shot with handler bindings, and core when/for macros
depends_on: [ADR-022, ADR-031, ADR-038, ADR-045, ADR-054, ADR-057]
supersedes: []
superseded_by: []
---

# ADR-058: Host-named effects (`Dialect::effect`), scoped `with` handlers, and core `when`/`for`

## Context

`klisp` already tracks host-defined IO capability tags in row-polymorphic effect rows (`ArenaEffectRow` at `src/types.rs:577`, ADR-054), supports compile-time literal-specialized host commands (`Dialect::specialized_command` at `src/lib.rs:435`, ADR-045), enforces capability allowlists via `SignatureContract` (`src/contract.rs:153`, ADR-038), and links effectful externs via `Linker` (ADR-057). Today, however, hosts register capability tags (`Dialect::io_capability` at `src/lib.rs:593`) separately from commands (`Dialect::command` at `src/lib.rs:423`, `CommandSig` at `src/io.rs:1075`), effects can only be handled externally by the Rust host through `StepResult` (`src/io.rs:1378`), and common effect-friendly control-flow macros (`when`, `for`) are absent from `prelude/core.klisp` (79 lines).

## Demand

- **Evidence:**
  - `src/lib.rs:423,435,593` splits effect declaration across three unrelated builder calls (`io_capability`, `command`, `specialized_command`) with no grouped interface naming an effect and its operations.
  - `src/io.rs:1378` (`StepResult`) is the sole handler boundary; `klisp` has no in-language handler form, so scripts cannot mock, intercept, or locally discharge effects in pure unit tests or dry-run combinators.
  - `prelude/core.klisp` omits `when` and `for`, forcing embedders (such as database hosts) to duplicate host-prefixed macros (`tx/when`, `tx/for`, `trigger/when`, `trigger/for`) in custom preludes.
- **Cost of leaving unmet:** Embedders maintain fragmented command/capability registrations and duplicated control-flow preludes, and users cannot test or compose effectful `klisp` functions without spinning up the full host runtime.

## Objective

Provide a host-registered named effect builder (`Dialect::effect`), scoped one-shot `(with [op fn-expr ...] body...)` handlers that discharge handled effects from the inferred `! #{...}` effect row, and `when`/`for` in `prelude/core.klisp` (and `prelude/standard.klisp`), while preserving 100% compatibility with `StepResult` host handlers, `Dialect::specialized_command`, and ADR-054 capability rows.

Reaching this objective satisfies the Demand by unifying capability tags and operations into one construct, enabling pure in-language mocking and effect discharge via `with`, and eliminating per-host control-flow prelude duplication.

## Decision

1. **Host-registered `Dialect::effect` builder (v1):**
   - Group a capability tag and its operations into one named interface on the Rust host via `Dialect::effect("db/read", |e| e.op(...).specialized_op(...))`, automatically registering `"db/read"` in `Dialect.io_capabilities` (`src/lib.rs:272`) and attaching `"db/read"` to every operation in the group.
   - Script-level `(defeffect ...)` declarations are deferred to a follow-up ADR so v1 avoids adding new top-level syntax, module visibility rules, and `Linker` merging of user-defined effects.
   - Operations use their registered command names directly (at most one `/`, e.g., `db/fetch` or `fetch`), matching `CommandSig::name`, `StepResult`, and `Journal` 1-to-1 with no bare-vs-qualified aliasing; specialized operations keep ADR-045 compile-time literal resolution.
2. **Scoped one-shot `(with [op fn-expr ...] body...)` handlers:**
   - Introduce a single Lisp-native handler form `(with [op-name fn-expr ...] body...)` matching `klisp`'s `let`/`loop` binding-vector syntax and implicit `do` in `body...` (`ADR-040`), accepting inline `(fn ...)` closures, `partial`, or reusable helper functions (no `handle` or `resume` keywords, and keeping `{...}` strictly for keyword-keyed records):
     ```lisp
     (with [db/fetch (fn [_ _] (some {:_id 1 :balance 50}))
            db/patch (fn [_ _] unit)]
       (debit "alice" 100))
     ```
   - **Tail-resumptive semantics and unwinding:** for handled operations, the handler `fn`'s return value is returned directly to the operation call site (one-shot, no delimited continuation capture, zero VM stack-copying overhead). `fail` remains handled exclusively by existing `recover` / `or-fail` / `try-opt`; when `body` or a handler closure raises `fail` or a runtime error, the VM pops active `with` frames cleanly as it unwinds through `Recover` and `Finally` frames.
   - **Effect discharge in the typer:** extend `ArenaEffectRow` (`src/types.rs:577`) to track invoked operation names alongside `io_caps` (keeping `Effects.io_caps` and ADR-054 `! #{...}` syntax backward compatible). A `with` binding vector discharges each handled operation from `body`'s synchronous effect row and removes capability `E` once no unhandled operation of `E` remains; across opaque boundaries that only declare a capability (`defsig` `! #{E}` or `ADR-057` extern `Signature`s), `E` fails closed and requires covering all ops of `E` to discharge. Any effects performed by the handler closures themselves are unioned into the outer row. Returned closures and `lazy` thunks retain their own effect rows (preventing effect escape), and open tails (`| e`) and `io_untagged` are never discharged. A fully handled `with` expression types as pure (`! #{}`).
   - **Specialized commands in `with` (`ADR-045`):** a `with` handler closure for a `Dialect::specialized_command` is unified against every resolved call site of that op inside `body`, rejecting heterogeneous param/return schemas or opaque extern callees at compile time with zero runtime casts.
   - **Host interop:** operations not intercepted by an enclosing `with` frame continue stepping to the Rust host via `StepResult` unchanged.
3. **Promote `when` and `for` to `prelude/core.klisp` (and `prelude/standard.klisp`):**
   - Add `(when cond body...)` and `(for [x xs] body...)` to both `prelude/core.klisp` and `prelude/standard.klisp` as `unit`-returning, effect-polymorphic control-flow macros over `if`, `do`, and `fold` (discarding body values and returning `unit`, matching imperative `tx/when`/`tx/for` usage), so every embedder shares one control-flow vocabulary.
4. **Persistence, `Linker`, and `klisp-capi` parity:**
   - Bump `ARTIFACT_VERSION` from `5` to `6` and `CACHE_VERSION` from `2` to `3` (`src/artifact.rs:31-32`) to serialize the new `with` bytecode ops and preserve active `with` handler frames inside `IoCache` snapshots across host `StepResult` yields.
   - Keep `Linker` (`ADR-057`) merging compatible with `with` bytecode and grouped effect commands, while failing closed across opaque extern `Signature` boundaries.
   - Bump `KLISP_ABI_VERSION` from `17` to `18` (`klisp-capi/src/build_info.rs:6`) and expose `Dialect::effect` builder parity in `klisp-capi`, `klisp.h`, and `klisp.hpp`.
5. **Backward compatibility:**
   - Existing `Dialect::io_capability`, `Dialect::command`, `Dialect::specialized_command`, `! #{...}` `defsig` syntax, `SignatureContract`, and `StepResult` host loops remain intact and interoperate with `Dialect::effect` and `with`.

### Rejected alternatives

- **Script-level `(defeffect ...)` in v1:** adds top-level form lowering, module export/visibility rules, `Linker` merging of user-defined effects, and host-boundary rejection of unhandled script-only effects before host `Dialect::effect` and `with` are proven. Deferred to a follow-up ADR.
- **Auto-synthesized `db.read/fetch` or multi-slash `db/read/fetch` op names:** multi-slash symbols conflict with `is_valid_opaque_type_name` (`src/lib.rs:240-253`) and Clojure/EDN symbol rules, while dot-joined aliasing introduces lossy name transforms and dual-name tracking across `with`, `StepResult`, and `Journal`.
- **Capability-only discharge without per-op tracking in `ArenaEffectRow`:** forces callers mocking one operation of a multi-op effect to stub every sibling operation in the effect group just to type a `with` block as pure.
- **Forbidding specialized commands in `with` or typing them via `dyn`:** forbidding them blocks unit-testing database hosts that rely on `ADR-045` (`tx/get`, `db/query`), while `dyn`-typed handlers shift handler return-type mismatches from compile time to runtime.
- **Aborting `fail` handler entries inside `with`:** mixes tail-resumptive and aborting control flow in one binding vector, duplicates `recover`'s typed multi-fail pattern matching and exhaustiveness checks (`ADR-022`), and creates ambiguity when sibling handler closures raise `fail`.
- **Deferring `klisp-capi` `Dialect::effect` bindings to a follow-up ADR:** leaves C/C++ hosts behind Rust host ergonomics instead of maintaining day-one parity like `ADR-054` and `ADR-057`.
- **Handler map syntax `(with {op fn ...} body...)`:** overloads `{...}` (strictly `:keyword`-keyed record literals everywhere else in `klisp`) with bare-symbol keys.
- **Body-first clause syntax `(with body (op [params...] expr...) ...)`:** avoids `(fn ...)` for inline handlers and threads with `->`, but restricts `body` to a single expression (requiring `do`) and forces arg-forwarding wrappers when passing reusable mock functions or `partial`.
- **Koka/ML-style `->` arrows and `(handle ... (resume ...))` syntax:** clashes with `klisp`'s Clojure-like `^ret [params]` metadata and `let`/`with-redefs` binding conventions.
- **Multi-shot algebraic continuations:** requires heap-allocated delimited continuations in the VM and breaks deterministic fuel/journal guarantees for minimal benefit in embedded hosts.
- **Replace `StepResult` host stepping with in-language handlers only:** breaks external Rust host execution (`ScopeSession`, `Journal` replay, C ABI stepping).
- **Split `when`/`for` into a separate ADR:** keeps one document covering the embedder effect ergonomics package together rather than fragmenting related prelude changes.

## Consequences

- **Positive:** One coherent effect abstraction across host registration, type inference, and local testing; pure in-memory unit testing of effectful functions via `(with [...] ...)`; shared `when`/`for` in `CORE_PRELUDE`; zero breaking changes to existing `klisp` embedders.
- **Trade-offs:** Adds a dynamic handler-frame variant to `HandlerFrame` (`src/eval.rs:312-327`) checked at `Callable::Command` call dispatch (`src/eval.rs:1268,2101,3094,4280`) before suspending with `PendingIo::Command` and yielding `StepResult::Command` (`src/io.rs:1666`) (note: `Op::LoadCommand` at `src/eval.rs:3532` only pushes `Callable::Command`), requires bumping `ARTIFACT_VERSION` (5 -> 6) and `CACHE_VERSION` (2 -> 3) in `src/artifact.rs:31-32` for new bytecode ops and `IoCache` snapshots, and requires a sound typing rule for `with` handlers over specialized commands (`ADR-045`) and escaping closures/`lazy` thunks.

## Measurement plan

| Gate | Command | Pass condition |
|------|---------|----------------|
| G1 effect registration (`Dialect::effect`) | `cargo test --lib effect` | `Dialect::effect` registers grouped capability + ops (including specialized ops) and infers `! #{...}` rows identically to ADR-054 |
| G2 `with` typing & discharge | `cargo test --lib with_handler` | Fully handled effects discharge from inferred `! #{...}` rows (typing as pure); handler-body effects propagate outward; arity/type mismatches fail at compile time |
| G3 VM dispatch & host fallback | `cargo test --lib io` | Intercepted ops invoke `with` closures with tail-resumptive return; unhandled ops yield `StepResult` to the Rust host; nested `with` scopes shadow and unwind cleanly |
| G4 core prelude & compatibility | `cargo test` | `when` and `for` work across pure and effectful bodies in `CORE_PRELUDE` and `prelude/standard.klisp`; full existing `klisp` test suite passes |
| G5 persistence, `Linker`, & C ABI | `cargo test --features modules && cargo test --manifest-path klisp-capi/Cargo.toml` | Artifact v6 and `IoCache` v3 round-trip active `with` frames, `Linker` merges `with` units, and `klisp-capi` passes with `KLISP_ABI_VERSION == 18` |

## Tasks

- [x] T1 Promote `when` and `for` (`unit`-returning, effect-polymorphic macros over `if`, `do`, `fold`) to `prelude/core.klisp` and `prelude/standard.klisp`, with unit tests across pure and effectful bodies
- [x] T2 Add `Dialect::effect` builder (`src/lib.rs`, `src/io.rs`) registering grouped capability + `op` + `specialized_op` commands with automatic `io_capabilities` attachment and validation, plus unit tests
- [x] T3 Lower `(with [op fn-expr ...] body...)` into IR (`src/ir.rs`, `src/lower.rs`, `src/macros.rs`), extend `ArenaEffectRow` (`src/types.rs`) with per-op tracking alongside `io_caps`, and implement `with` typing/discharge in `src/typer.rs` (including ADR-045 specialized op unification, opaque-boundary fail-closed discharge, and closure/`lazy` escape safety) (after: T2)
- [x] T4 Emit `with` bytecode ops (`src/bytecode.rs`, `size_of::<Op>() == 16`), add `HandlerFrame::With` (`src/eval.rs`), intercept `Callable::Command` call dispatch with tail-resumptive return and host `StepResult` fallback, and unwind cleanly on `fail`/runtime errors alongside `Recover`/`Finally` (after: T3)
- [ ] T5 Bump `ARTIFACT_VERSION` to `6` and `CACHE_VERSION` to `3` (`src/artifact.rs`) to serialize `with` ops and preserve active `with` frames in `IoCache` snapshots, and verify `Linker` (`src/linker.rs`) merging and opaque extern fail-closed behavior (after: T4)
- [ ] T6 Bump `KLISP_ABI_VERSION` to `18` (`klisp-capi/src/build_info.rs`, `klisp-capi/include/klisp.h`), expose `Dialect::effect` builder bindings and tests in `klisp-capi`/`klisp.hpp`, and update user docs (`docs/guide/io.md`, `docs/guide/language.md`, `docs/guide/rust-api.md`) (after: T5)
- [x] G1 Effect registration (`Dialect::effect`): `cargo test --lib effect` passes (after: T2)
- [x] G2 `with` typing and discharge: `cargo test --lib with_handler` passes (after: T3)
- [ ] G3 VM dispatch and host fallback: `cargo test --lib io` passes (after: T4)
- [ ] G4 Core prelude and compatibility: `cargo test` passes with `when`/`for` in `CORE_PRELUDE` and `prelude/standard.klisp` (after: T1, T4)
- [ ] G5 Persistence, `Linker`, and C ABI: `cargo test --features modules && cargo test --manifest-path klisp-capi/Cargo.toml` passes with artifact v6, `IoCache` v3, and `KLISP_ABI_VERSION == 18` (after: T5, T6)
