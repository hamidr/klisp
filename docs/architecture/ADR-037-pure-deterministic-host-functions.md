---
id: ADR-037
title: Pure deterministic host functions on Dialect
status: implementing
date: 2026-12-10
status_date: 2026-12-10
summary: Allow hosts to register typed, pure, deterministic Rust functions on Dialect callable without the io effect
depends_on: [ADR-004, ADR-006, ADR-019, ADR-021, ADR-022, ADR-028, ADR-032, ADR-034]
supersedes: []
superseded_by: []
---

# ADR-037: Pure deterministic host functions on Dialect

## Context

`Dialect` (`src/lib.rs:236-257`) currently provides two ways to expose Rust
host operations: `Dialect::command` (which adds `! {io}` and suspends the VM
into `StepResult::Command` + `Journal`) and `Dialect::pipe_source` (which
produces a lazy `(pipe T)` executed by an external stream driver). Builtin
functions executed synchronously inside `CompiledFn::call` are a closed Rust
`Builtin` enum (`src/bytecode.rs:112`, `src/eval.rs:1796`).

## Demand

Hosts with pure, synchronous evaluation paths cannot expose domain-specific
deterministic Rust primitives (such as regex matching, hashing, vector
distance, Unicode normalization, or date parsing) to pure scripts. Evidence:
in `knot`, 10 of 13 extension roles (`fn`, `pred`, `weight`, `heuristic`,
`order`, `check`, `convert`, `derive`, `tokenize`, `score`) are strictly pure
(`knot-lisp/src/role.rs:244-258`) and run synchronously on the query or write
path via `CompiledFn::call` (`knot-lisp/src/function.rs:140-166`). Left unmet,
hosts must either patch `klisp`'s core `Builtin` enum (breaking upstream
compatibility) or move pure roles onto effectful `! {io}` stepping and pay
VM-suspension and `Journal` serialization overhead on every hot-path call.

## Objective

Pass condition: a host can register typed, pure, deterministic Rust functions
on `Dialect` (for example `Dialect::pure_fn(sig, handler)`), scripts call them
with normal function syntax and zero `! {io}` effect, the VM charges fuel and
host `Budget` around each call, runtime type/arity mismatches are prevented by
static typing, and compiled artifacts record the required host pure-function
signatures so loading fails loudly if a required host function is missing or
mismatched. This satisfies the Demand by letting pure host roles call host Rust
primitives without forking `klisp` or introducing `io`.

## Decision

1. **Typed registration on `Dialect`.** Add `Dialect::pure_fn(sig: CommandSig,
   handler: Arc<dyn HostPureFn + Send + Sync>)` (plus a closure helper) where
   `CommandSig` defines parameter and return boundary types (excluding `Pipe`
   and open returns, matching `command` rules) and `HostPureFn::call(&self,
   args: &[Value], ctx: &HostCallContext) -> Result<Value, HostPureError>` runs
   synchronously. Requiring `Send + Sync` preserves `Dialect` and `CompiledFn`
   `Send + Sync + Clone` guarantees (`src/lib.rs:141-155`, ADR-031). Registered
   names are excluded from `free_symbols` (`src/lib.rs:731-750`) and
   `declare_with_resolver`, and support first-class value position and
   `partial` identically to `Dialect::command`.
2. **No `io` or `fail` effect.** Calling a registered pure host function leaves
   the inferred effect row unchanged (`Effects::is_pure()` stays true). A
   `HostPureError` maps to `CallError::Body` (runtime error, not catchable by
   `recover`), matching core `klisp` builtins; hosts that want recoverable
   error outcomes return `Option` or a `defdata` union.
3. **Bytecode and artifact binding.** Add `Op::CallHostPure(u16, u16)` (and
   `Op::TailCallHostPure`) indexing a `host_pure_fns: Vec<CommandSig>` table
   on `Program`, paired with `host_pure_handlers: Vec<Arc<dyn HostPureFn + Send
   + Sync>>` bound onto `CompiledFn` at compile or load time so
   `CompiledFn::call(&args, &limits)` stays unchanged. Artifacts omit
   `:host_pure_fns` when empty (preserving full backwards compatibility with
   existing `ARTIFACT_VERSION = 3` pure and `io` artifacts,
   `src/artifact.rs:28,103`) and serialize `:host_pure_fns` names and
   signatures (never function pointers) when non-empty. Loading an artifact
   that references pure host functions uses
   `CompiledFn::from_artifact_text_with_dialect(&dialect, text)` (and
   `from_artifact_text_with_dialect_and_limits(&dialect, text, limits)`),
   binding every named signature against `dialect` before returning a callable
   `CompiledFn`; `from_artifact_text` returns `ArtifactError::InvalidFormat` if
   any pure host function is unbound (preserving exhaustive `ArtifactError`
   matching at `src/artifact.rs:33`).
4. **Resource accounting, return validation, and stack contract.** Each
   `CallHostPure` charges a base fuel cost, allows the handler to charge extra
   fuel and memory via `HostCallContext` (`charge_fuel`, `budget()`,
   `is_cancelled()`), always validates the returned `Value` iteratively against
   the declared return `CommandType` (returning `CallError::Body` on mismatch
   to preserve VM type soundness in both debug and release builds), and
   documents the same bounded-stack contract as `with_loader`: host handlers
   must not recurse unboundedly on the caller's 64 KiB thread stack.
5. **Call-graph gate.** The single dynamic dispatch site in `eval.rs` is
   explicitly classified in `scripts/callgraph-indirect.txt` and tested under
   `scripts/callgraph-gate.sh`.

### Rejected alternatives

- Adding domain functions directly to `klisp::Builtin`: bloats core `klisp`
  with host-specific dependencies (regex, crypto, GIS, ML) and violates
  `klisp`'s two-dependency core (ADR-004, ADR-034).
- Running pure host helpers as `io` commands with a synchronous in-memory
  driver: forces `! {io}` into pure role signatures, prevents pure-role gating,
  and pays `IoCache`/`Journal` overhead on every query row.
- Allowing `HostPureFn` to declare a typed `fail` effect: complicates
  `CommandSig`, `typer.rs`, and artifact codecs, and diverges from core
  builtins (which use `CallError::Body` for runtime faults and `Option` /
  `defdata` for recoverable outcomes).
- Separate `HostRegistry` passed at load/call time: forces hosts to maintain
  two parallel registries (`Dialect` and `HostRegistry`) in sync and widens
  `CompiledFn::call` / load signatures.
- Validating `HostPureFn` return values only in `debug_assertions`: allows a
  buggy release handler to inject a wrong-typed `Value` onto the typed VM
  stack and violate soundness.

## Consequences

- `klisp` remains two core dependencies while hosts gain an escape hatch for
  pure deterministic domain primitives.
- Determinism and stack safety of registered `HostPureFn` implementations
  become a documented host responsibility (same trust boundary as `Budget` and
  `with_loader`).
- Artifacts that call pure host functions are no longer self-contained to
  execute without a matching host registry at load time, though they remain
  inspectable and signature-verifiable.
- `klisp-capi` will need a corresponding C function-pointer registration API
  in a follow-up if non-Rust hosts need pure host functions.

## Measurement plan

- G1 Pure inference and execution: tests verify a registered `Dialect::pure_fn`
  compiles with an empty effect row, executes inside `CompiledFn::call`,
  respects fuel/memory/cancel limits, and rejects type-mismatched calls at
  compile time.
- G2 Artifact binding safety: tests verify serializing and reloading an
  artifact with `host_pure_fns` succeeds when the registry matches every
  signature and fails with `ArtifactError` when a function is missing or its
  signature differs.
- G3 Full gates: `scripts/gates.sh` passes, including
  `scripts/callgraph-gate.sh` with the single classified indirect call site.

## Tasks

- [ ] T1 Add `HostPureFn`, `HostCallContext`, `HostPureError`, and `Dialect::pure_fn` / `pure_fns` (`Send + Sync`), wire pure host functions into `free_symbols`, `declare_with_resolver`, `lower.rs`, and `typer.rs` (pure effect row, first-class value and `partial` support, compile-time type/arity checks), with unit tests
- [ ] T2 Add `Op::CallHostPure` / `Op::TailCallHostPure` in `src/bytecode.rs` and synchronous VM dispatch in `src/eval.rs` with fuel/budget/cancel via `HostCallContext`, `HostPureError -> CallError::Body`, and always-on iterative return `Value` type validation, with unit tests (after: T1)
- [ ] T3 Serialize optional `:host_pure_fns` (omitted when empty for v3 compatibility) and `CallHostPure` opcodes in `src/artifact.rs`, add `CompiledFn::from_artifact_text_with_dialect` / `from_artifact_text_with_dialect_and_limits` with signature binding checks, refuse unbound artifacts in `from_artifact_text` with `ArtifactError::InvalidFormat`, and add round-trip/mismatch tests (after: T2)
- [ ] T4 Document `Dialect::pure_fn`, `HostPureFn`, `HostCallContext`, `HostPureError`, `from_artifact_text_with_dialect`, and the determinism/stack-safety contract in `docs/guide/rust-api.md` with runnable doc-tests (after: T3)
- [ ] G1 Run tests verifying registered `Dialect::pure_fn` compiles pure, executes in `CompiledFn::call`, respects fuel/memory/cancel limits, validates return types, and rejects type-mismatched calls at compile time (after: T4)
- [ ] G2 Run tests verifying artifact serialization and reload succeeds with matching `Dialect` and fails with `ArtifactError::InvalidFormat` on missing or mismatched pure host functions (after: T4)
- [ ] G3 Run full tests (`--all-features` and `--no-default-features`), doc-tests, clippy (`-D warnings` both matrices), rustfmt on touched files, and `scripts/callgraph-gate.sh` confirming zero new cycles and only the expected dispatch site in `eval.rs` (after: T4)
