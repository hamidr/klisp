---
id: ADR-006
title: Stack bytecode VM with serializable compiled artifacts and IO continuation snapshots
status: implemented
date: 2026-11-30
status_date: 2026-11-30
summary: Replace tree-walk evaluator with a stack bytecode VM supporting artifact and IO snapshot serialization
depends_on: [ADR-001, ADR-003, ADR-004, ADR-005]
supersedes: []
superseded_by: []
---

# ADR-006: Stack bytecode VM with serializable compiled artifacts and IO continuation snapshots

## Context

`klisp` currently evaluates functions with a tree-walking interpreter over
`Arc<Expr>` and linked-list environments `Option<Arc<EnvNode>>` (`src/eval.rs`),
and closures hold opaque `Arc<Lambda>` pointers (`src/value.rs`). That design
has three limitations for an embedding host:

1. **OS stack recursion on non-tail calls.** While tail calls loop in place,
   non-tail calls (`(+ 1 (deep n))`) recurse on the Rust call stack, forcing a
   low default `DEFAULT_MAX_DEPTH = 250` to avoid overflowing a 1 MiB thread
   stack.
2. **Per-binding `Arc` allocations and $O(\text{depth})$ variable lookup.**
   Every function call or `let` binding allocates a new `Arc<EnvNode>`, and
   every variable reference walks the linked list by symbol name.
3. **Non-serializable compiled programs and IO continuations.** Because
   `Program` and `Func` contain `Arc<Lambda>` AST pointers and linked `EnvNode`
   chains, a host cannot serialize a pre-compiled bytecode artifact or persist a
   suspended `IoCache` continuation snapshot across process restarts without
   re-parsing, re-typechecking, and replaying the IO chain from step 0.

## Decision

1. **Bytecode compiler and stack VM (`src/bytecode.rs`, `src/eval.rs`).**
   - After Hindley-Milner type inference and signature checking, the typed
     `Lambda` AST (and module `def` table) compiles into a flat `BytecodeProgram`
     consisting of a table of `Chunk` prototypes (`params_count`, `code: Vec<Op>`,
     `positions: Vec<Pos>`).
   - Local variables, `let` bindings, `match` pattern bindings, and parameters
     resolve at compile time to 0-based frame-relative stack slot indices (`u16`).
   - Closures (`Value::Func(Func(Callable::Closure { chunk_id, captures }))`)
     store a `u32` chunk index into `BytecodeProgram::chunks` and a flat
     `Arc<Vec<Value>>` of captured values, eliminating `Arc<Lambda>` and
     `EnvNode` from runtime execution.
   - The VM runs a single iterative loop with an explicit heap-allocated operand
     stack (`Vec<Value>`) and call-frame stack (`Vec<CallFrame>`), never
     recursing on the Rust call stack. `TailCall` reuses the top `CallFrame` in
     place.
2. **Serializable compiled artifacts (`CompiledFn::to_artifact_text` / `from_artifact_text`, `ArtifactError`).**
   - A `CompiledFn` serializes to and from versioned EDN text (`{:version 1
     :name ... :signature ... :expanded ... :commands [...] :chunks [...]}`),
     parsed with `clojure-reader` under `SourceLimits`.
   - `CompiledFn::from_artifact_text` validates chunk indices, slot bounds, and
     opcode targets at load time, reconstructing a ready-to-run `CompiledFn`
     without running macro expansion or Hindley-Milner type inference.
3. **Serializable IO continuation snapshots (`IoCache::to_text` / `from_text`).**
   - Because closures in `ContFrame` are `{ chunk_id: u32, captures: Vec<Value> }`,
     an `IoCache` at a suspended `StepResult::Command` serializes its entire
     continuation stack (`Then`, `Map`, `Catch`, `All`), argument vector,
     pending command, and journal prefix to versioned EDN text (`{:version 1
     ...}`) and restores from text with `IoCache::from_text`.
   - A host can persist both the `Journal` and the `IoCache`
     snapshot in its outbox and resume in $O(1)$ across process restarts via
     `CompiledFn::step_cached`.

### Rejected alternatives

- **External `stacker` crate for stack growth**: introduces `unsafe` FFI and an
  external dependency, violating PRD-001 R12 and ADR-004's single-dependency
  rule, and does not make closures or bytecode serializable.
- ** adding `serde` + `bincode`**: adds third-party dependencies and opaque
  binary formats that cannot be audited as plain text or parsed with
  `clojure-reader`.
- **Keeping the tree-walk evaluator alongside the bytecode VM**: violates R14
  (replacement removes the old implementation so a fallback does not double the
  surface or hide bugs).

## Consequences

- `cargo tree --edges normal --depth 1` still lists only `clojure-reader`, and
  `src/` still contains zero `unsafe` code.
- Fuel is charged per bytecode instruction (and per builtin collection element),
  remaining deterministic and bounded.
- Non-tail recursion depth is enforced against the VM's heap `Vec<CallFrame>`
  (`Limits.max_depth`) rather than the OS thread stack.

## Measurement plan

Run from the klisp repository root. A `cargo test <filter>` gate passes only if
it runs at least one test.

- **Bytecode VM**: `cargo test --all-features` passes all existing language,
  macro, module, and IO tests on the bytecode VM with zero OS-stack recursion.
- **Artifact serialization**: `cargo test artifact_round_trip` serializes and
  restores compiled functions (including closures, recursion, module helpers,
  and IO commands) via `to_artifact_text` / `from_artifact_text` and verifies
  identical signatures and call outcomes.
- **Snapshot serialization**: `cargo test --features io io_cache_snapshot_round_trip`
  suspends a multi-step IO chain, serializes `IoCache` with `to_text`, restores
  it in a fresh `IoCache::from_text`, and resumes `step_cached` in $O(1)$
  without replaying prior steps.

## Tasks

- [x] T1: Replace tree-walk evaluator and `Callable::Lambda` with stack bytecode compiler and VM (`src/bytecode.rs`, `src/eval.rs`, `src/value.rs`).
- [x] T2: Add versioned EDN artifact serialization (`CompiledFn::to_artifact_text`, `CompiledFn::from_artifact_text`, `ArtifactError`) with bytecode structural verification.
- [x] T3: Add versioned EDN continuation snapshot serialization (`IoCache::to_text`, `IoCache::from_text`) for $O(1)$ cross-process IO resumption.
- [x] G1: Verify `artifact_round_trip`, `io_cache_snapshot_round_trip`, and full 48-combination feature powerset under `cargo test --all-features`.
