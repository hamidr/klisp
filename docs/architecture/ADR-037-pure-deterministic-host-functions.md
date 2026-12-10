---
id: ADR-037
title: Pure deterministic host functions on Dialect
status: proposed
date: 2026-12-10
status_date: 2026-12-10
summary: Allow hosts to register typed, pure, deterministic Rust functions on Dialect callable without the io effect
depends_on: [ADR-004, ADR-006, ADR-022, ADR-032]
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
   handler: Arc<dyn HostPureFn>)` (or a closure wrapper) where `CommandSig`
   defines parameter and return boundary types (excluding `Pipe` and open
   returns, matching `command` rules) and `HostPureFn::call(&self, args:
   &[Value], ctx: &HostCallContext) -> Result<Value, HostPureError>` runs
   synchronously.
2. **No `io` effect.** Calling a registered pure host function leaves the
   inferred effect row unchanged (`Effects::is_pure()` stays true). A
   `HostPureError` maps to `CallError::Body` (runtime error, not catchable by
   `recover`), or optionally a typed `fail` if declared in the signature (see
   Open questions).
3. **Bytecode and artifact binding.** Add `Op::CallHostPure(u16, u16)` (and
   `Op::TailCallHostPure`) indexing a `host_pure_fns: Vec<CommandSig>` table
   on `Program`. Artifacts serialize `host_pure_fns` names and signatures,
   never function pointers. Loading an artifact that references pure host
   functions requires `CompiledFn::from_artifact_text_with_dialect` (or a
   `HostRegistry`) that binds every named signature before returning a
   callable `CompiledFn`; `from_artifact_text` returns
   `ArtifactError::MissingHostFn` if any are unbound.
4. **Resource accounting and stack contract.** Each `CallHostPure` charges a
   base fuel cost, allows the handler to charge extra fuel and memory via
   `HostCallContext` (`charge_fuel`, `budget()`, `is_cancelled()`), and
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

## Open questions

- Should `HostPureFn` be allowed to declare a typed `fail` error (catchable by
  `recover`), or only unrecoverable runtime errors (`CallError::Body`) and
  `Option` / `defdata` return values?
- Should `Dialect` hold the `Arc<dyn HostPureFn>` handlers directly (making
  `Dialect` non-serializable but ergonomic for `declare_with`), or should
  `Dialect` hold only `CommandSig`s while a separate `HostRegistry` supplies
  handlers at `call` / `from_artifact_text` time?
- Should `HostPureFn::call` validate the returned `Value` against the declared
  return `CommandType` in debug builds only or always (preventing host bugs
  from violating VM type soundness)?
