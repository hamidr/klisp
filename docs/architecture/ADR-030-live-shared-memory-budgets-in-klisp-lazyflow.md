---
id: ADR-030
title: End-to-end live shared memory budgets in klisp-lazyflow over lazyflow 0.15
status: implementing
date: 2026-12-07
status_date: 2026-12-07
summary: Adopt lazyflow 0.15 and wire a shared host Budget through klisp-lazyflow operators, VM calls, and accumulators
depends_on: [ADR-009, ADR-011, ADR-014, ADR-022]
supersedes: []
superseded_by: []
---

# ADR-030: End-to-end live shared memory budgets in klisp-lazyflow over lazyflow 0.15

## Context

`klisp::Limits` (`src/budget.rs:38-44`) integrates with a host's live memory
arena through `&dyn Budget` (`charge` and `release`), whereas
`klisp-lazyflow::PipeLimits` (`klisp-lazyflow/src/lib.rs:27-44`) currently
accepts only a flat `max_memory_bytes: Option<usize>` that allocates a fresh,
isolated `ByteCapBudget` per element evaluation
(`klisp-lazyflow/src/lib.rs:335-386`). Concurrent pipes in one host request
cannot share a live arena cap, and neither `lazyflow` buffering operators
(`chunks`, `chunks_timeout`, `zip`, `flat_map`, `merge`, `collect`) nor
`klisp-lazyflow` accumulators (`Fold`, `eval_io_func` sub-journals) charge the
host budget (`PRD-003-host-embedding-ergonomics`).

`lazyflow` `v0.15.0` (`6b42768`) adds `MemoryBudget: Send + Sync`,
`MemoryContext` (`.with_sizer::<T>()`, `.with_vec_sizer::<T>()`,
`.with_pair_sizer::<A, B>()`), `Pipe::with_memory_budget(ctx)` with outer-wins
scoping across all buffering operators and `collect`, and
`PipeError::MemoryExceeded`. `klisp::Value::heap_bytes()` is already `pub`
(`src/value.rs:1275`).

## Decision

Upgrade `klisp-lazyflow` to `lazyflow` `v0.15.0` and wire a single shared
`Arc<dyn Budget + Send + Sync>` end to end across `lazyflow` operators, VM
evaluations, and `klisp-lazyflow` accumulators:

1. **Upgrade dependency (`klisp-lazyflow/Cargo.toml`).**
   - Pin `lazyflow` to `v0.15.0` (`rev = "6b427686cfb9d6adebeab2cc301dfa7782b17fe3"`,
     `version = "0.15.0"`).
2. **`PipeLimits` budget handle (`klisp-lazyflow/src/lib.rs`).**
   - Keep `klisp::Budget` itself without a `Send + Sync` bound so single-
     threaded `Cell`-based budgets in `klisp::Limits` keep working unchanged.
   - Add `pub budget: Option<Arc<dyn Budget + Send + Sync>>` and
     `pub fn with_budget(mut self, budget: Arc<dyn Budget + Send + Sync>) -> Self`
     on `PipeLimits` (and update `PipeLimits`'s `Debug` impl to show whether a
     shared budget is attached).
   - `with_budget` clears `max_memory_bytes` and `with_max_memory_bytes` clears
     `budget`. Store the resolved `Option<Arc<dyn Budget + Send + Sync>>` in a
     `OnceLock` on `StreamBudgetState` (keeping `StreamBudgetState::new()`
     source-compatible): `limits.budget.clone()` if set, else one pipe-wide
     `Arc<ByteCapBudget::new(n)>` for `limits.max_memory_bytes`, else `None`
     (`Unlimited`), so every stage, VM call, accumulator, and nested
     `StepResult::Pipe` shares the exact same budget instance.
3. **Bridge to `lazyflow::MemoryBudget` and `MemoryContext`.**
   - Implement a crate-private adapter `KlispMemoryBudget(Arc<dyn Budget + Send + Sync>)`
     for `lazyflow::MemoryBudget` mapping `BudgetExceeded` to `MemoryExceeded`.
   - Build one `Arc<MemoryContext>` with:
     - `.with_sizer::<Value>(|v| v.heap_bytes())`
     - `.with_vec_sizer::<Value>()`
     - `.with_pair_sizer::<Value, Value>()`
   - Attach it at the outermost point in `compile_pipe_with_state` via
     `pipe.with_memory_budget(ctx)` so `lazyflow` 0.15's outer-wins scoping
     budgets `chunks`, `chunks_timeout`, `zip`, `flat_map`, `merge`, and
     `collect`.
   - Pass the same resolved `Arc<dyn Budget + Send + Sync>` into
     `eval_pure_func` and `eval_io_func` instead of creating per-element
     `ByteCapBudget`s.
4. **RAII accounting for `Fold`, `Scan`, and IO sub-journals.**
   - Add a crate-private `BudgetGuard` holding `Option<Arc<dyn Budget + Send + Sync>>`
     and `charged: usize` whose `Drop` releases all remaining bytes.
   - In `PipeTerminal::Fold` and `PipeStage::Scan` (`klisp-lazyflow/src/lib.rs:1358-1383`),
     charge the initial `acc.heap_bytes()` and adjust by each step's
     `acc.heap_bytes()` delta; release on return, error, or drop.
   - In `eval_io_func`, charge each appended `sub_journal` entry's argument and
     result `Value::heap_bytes()`, releasing when the element finishes, errors,
     or drops.
5. **Unified `PipeError::MemoryExceeded` mapping.**
   - Map `CallError::Memory` in `call_error_to_pipe_error`
     (`klisp-lazyflow/src/lib.rs:303-306`) and `BudgetGuard` charge failures to
     `PipeError::MemoryExceeded` (after calling `limits.cancel.cancel()`),
     matching `lazyflow` 0.15's operator and `collect` errors.

### Rejected alternatives

- **Adding `Send + Sync` to `klisp::Budget`**: breaks single-threaded
  `Cell`-based budgets used with `klisp::Limits`.
- **Introducing a separate `SyncBudget` trait in `klisp`**: adds redundant
  trait surface when `Arc<dyn Budget + Send + Sync>` already expresses the
  bound directly in `klisp-lazyflow`.
- **Keeping string `PipeError::Custom` for `CallError::Memory`**: forces hosts
  to handle two different error representations for VM vs operator memory
  exhaustion.
- **Budgeting `Collect` in `klisp-lazyflow` via `try_fold_chunks` on `lazyflow` 0.14.5**:
  leaves `chunks`, `chunks_timeout`, `zip`, `flat_map`, and `merge` buffers
  unbudgeted.

## Consequences

- Concurrent `klisp-lazyflow` pipes sharing one host `Budget` enforce a single
  live arena cap across `lazyflow` buffering operators, `collect`, per-element
  VM allocations, `Fold` accumulators, and IO sub-journals, releasing every
  charged byte on completion, error, cancellation, or drop.
- `with_max_memory_bytes` remains a source-compatible convenience wrapper and
  now enforces a pipe-wide cap rather than isolated per-element caps.
- Adding `pub budget` to `PipeLimits` and returning `PipeError::MemoryExceeded`
  for `CallError::Memory` are `0.9.0` minor-version breaking changes (for
  struct-literal `PipeLimits` callers and tests matching the old string error),
  to be documented in `docs/guide/upgrading.md`.

## Measurement plan

Run from the `klisp` repository root inside `nix develop -c ...`. A
`cargo test <filter>` gate passes only if it runs at least one test.

- **Shared live budget and operator/accumulator accounting**:
  `cargo test --manifest-path klisp-lazyflow/Cargo.toml shared_budget` verifies:
  - per-element VM allocations, `chunks`, `chunks_timeout`, `zip`, `flat_map`,
    `merge`, `collect`, `Fold` and `Scan` accumulators, and `eval_io_func`
    sub-journals charge against the shared host `Budget` and return
    `PipeError::MemoryExceeded` when the cap is exceeded;
  - all charged bytes return to `0` on completion, error, cancellation, and
    early drop;
  - concurrent pipes sharing one atomic `Budget` never exceed the cap and
    return to `0` after completion;
  - `with_max_memory_bytes` enforces a pipe-wide cap and `with_budget` /
    `with_max_memory_bytes` precedence behaves as specified.
- **Full workspace regression**:
  `cargo test --manifest-path klisp-lazyflow/Cargo.toml`,
  `cargo test --manifest-path klisp-spec/Cargo.toml --all-features`, and
  `cargo test --all-features` all pass.
- **Static checks**: `cargo fmt --check`,
  `cargo clippy --manifest-path klisp-lazyflow/Cargo.toml --all-targets -- -D warnings`,
  and `docmeta-check docs` all pass cleanly.

## Tasks

- [x] T1 Upgrade klisp-lazyflow to lazyflow 0.15.0 (6b427686), add PipeLimits.budget/with_budget with StreamBudgetState OnceLock resolution, wire KlispMemoryBudget + MemoryContext via Pipe::with_memory_budget and VM callbacks, and map CallError::Memory to PipeError::MemoryExceeded
- [x] T2 Add RAII BudgetGuard and wire accumulator accounting into PipeTerminal::Fold, PipeStage::Scan, and eval_io_func sub-journals (after: T1)
- [ ] T3 Add shared_budget unit/concurrency tests in klisp-lazyflow and update docs/guide/upgrading.md and docs/guide/pipes.md (after: T2)
- [ ] G1 Run cargo test --manifest-path klisp-lazyflow/Cargo.toml shared_budget (after: T3)
- [ ] G2 Run klisp-lazyflow, klisp-spec --all-features, and klisp --all-features test suites (after: T3)
- [ ] G3 Run cargo fmt --check, cargo clippy on klisp-lazyflow, and docmeta-check docs (after: T3)
