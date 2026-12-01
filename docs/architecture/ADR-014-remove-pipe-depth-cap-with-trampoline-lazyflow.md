---
id: ADR-014
title: Remove MAX_PIPE_DEPTH via trampoline lazyflow and iterative bridge
status: implemented
date: 2026-12-01
status_date: 2026-12-01
summary: Pin lazyflow 0.14.4, make bridge lowering and nested terminals stack-safe, remove MAX_PIPE_DEPTH, supersede ADR-013
depends_on: [ADR-011, ADR-013]
supersedes: [ADR-013]
superseded_by: []
---

# ADR-014: Remove MAX_PIPE_DEPTH via trampoline lazyflow and iterative bridge

## Context

`MAX_PIPE_DEPTH` (176, `src/value.rs:392`) and ADR-013's run-time nesting
budget (`klisp-lazyflow/src/lib.rs:565-587`) exist solely because `lazyflow`
<= 0.14.3 and `klisp-lazyflow` recursed on the OS thread stack during
lowering, pull polling, nested `flat_map`, nested `eval_map`/`for_each`
terminals, and teardown.

Because `176` is an empirical proxy calibrated to `aarch64-darwin` debug stack
frames, it is inherently brittle: at-cap `for_each` terminal nesting already
had only ~3 KiB of headroom on a 2 MiB debug thread (ADR-013 Consequences),
and updating `lazyflow` from `0.14.3` to `0.14.4` immediately broke all three
`for_each` tests in `klisp-lazyflow/tests/io_closure_nesting_cap.rs` with
`SIGABRT` stack overflow. Meanwhile, `klisp` carries 949 lines of
platform-calibrated child-process stack probes (`pipe_depth_cap.rs`,
`flat_map_nesting_cap.rs`, `io_closure_nesting_cap.rs`, and `common/mod.rs`).

`lazyflow 0.14.4` (lazyflow ADR-006) replaced recursive pull futures and
nested factory closures with an iterative `PlanNode` graph and heap-stack
`PullDriver` trampoline. All `lazyflow` linear chains, `zip`, `chain`,
`timeout`, `concurrently`, and recursive `flat_map` now build, pull, and drop
in O(1) OS stack depth (verified on 256 KiB debug threads).

Only three OS-stack recursion sites remain across `klisp` and `klisp-lazyflow`:

1. `PipeVal` drop (`src/value.rs`): `StageChain` has an iterative `Drop`
   (`src/value.rs:345`), but `PipeVal` itself does not, so dropping a deeply
   nested `PipeHead::Merge` or `PipeHead::Zip` tree recurses on the OS stack.
2. `Lowering::pipe` / `Lowering::head` (`klisp-lazyflow/src/lib.rs:618`),
   which recurses on `PipeHead::Merge` and `PipeHead::Zip`.
3. `eval_io_func` (`klisp-lazyflow/src/lib.rs:331`) <->
   `run_terminal_with_state` (`klisp-lazyflow/src/lib.rs:1199`), which
   mutually recurse when an `eval_map` closure or `for_each` action runs a
   nested pipe terminal (`StepResult::Pipe`).

## Decision

1. **Pin `lazyflow 0.14.4`.** Update `klisp-lazyflow/Cargo.toml` from
   `lazyflow = "0.14.2"` to `lazyflow = "0.14.4"` (and update
   `klisp-lazyflow/Cargo.lock`).
2. **Iterative `PipeVal::drop` and iterative bridge lowering.** Add an
   iterative `Drop for PipeVal` in `src/value.rs` (unlinking uniquely owned
   `Merge`/`Zip` `Arc<PipeVal>` inputs onto a heap `Vec` worklist, and
   detaching `Value::Pipe` inside `detach_owned_children` for closure
   captures). Rewrite `Lowering::pipe` / `Lowering::head` in
   `klisp-lazyflow/src/lib.rs` to lower `PipeHead::Merge` and `PipeHead::Zip`
   sub-graphs iteratively with an explicit post-order `Vec` worklist, keeping
   pointer memoization (`lowered_inputs`), `reads_host_source` handling, and
   `PrefixPlans` unchanged.
3. **Stack-safe nested terminals via `tokio::spawn` (`eval_map` and `for_each`).**
   When `eval_io_func` executes a nested `StepResult::Pipe` terminal, spawn
   `run_terminal_with_state` onto a new Tokio task (`tokio::spawn`) and await
   its `JoinHandle` (mapping panics/cancellation cleanly to `PipeError`). Each
   nested terminal runs on its own heap-allocated task at OS stack depth 1,
   sharing `Arc<StreamBudgetState>` for fuel, memory, and cancellation. This
   eliminates OS-stack recursion for both `eval_map` and `for_each` with no
   nesting depth cap.
4. **Remove `MAX_PIPE_DEPTH`, supersede ADR-013, and make `max_pipe_operators`
   host-configurable.** Delete `MAX_PIPE_DEPTH`, `PipeVal::depth` /
   `head_depth` depth-cap enforcement, and the bridge's `inner_base` /
   `charge_nesting` plumbing. Replace the hardcoded `MAX_PIPE_OPERATORS`
   constant with `DEFAULT_MAX_PIPE_OPERATORS = 16_384` plus configurable
   `max_pipe_operators: usize` fields on `Limits` (`src/budget.rs`),
   `SourceLimits` (`src/syntax.rs`, used by `IoCache::from_text_with`), and
   `PipeLimits` (`klisp-lazyflow/src/lib.rs`), checked at stage builtins,
   snapshot/artifact decode, and bridge lowering.
5. **Replace stack-probe tests with portable stack-safety tests.** Delete
   `klisp-lazyflow/tests/pipe_depth_cap.rs`, `flat_map_nesting_cap.rs`, and
   `io_closure_nesting_cap.rs` (and `tests/common/mod.rs` if unused), and
   replace them with portable 256 KiB debug-thread tests proving 1,000+ deep
   `merge`/`zip`, `flat_map`, `eval_map`, and `for_each` nesting run cleanly
   without overflowing or hitting a depth cap. Update `README.md` and
   `docs/architecture/ADR-011-flat-pipe-chains-and-stage-fusion.md` notes, and
   link `supersedes: [ADR-013]` / `superseded_by: [ADR-014]` when ADR-014 is
   accepted.

### Rejected alternatives

- **Keep `MAX_PIPE_DEPTH` and add a 5x surcharge for `for_each`:** preserves
  a target-calibrated magic constant in `klisp` core that breaks whenever
  debug stack frames grow, even though `lazyflow 0.14.4` removed the
  underlying recursion.
- **Keep `MAX_PIPE_DEPTH` only for `klisp` core and drop ADR-013:** still
  imposes an arbitrary 176-stage limit on valid non-fusable pipes (`take`,
  `drop`, `scan`, `zip`, `merge`) that `lazyflow 0.14.4` executes in O(1)
  stack.
- **Remaining-stack guard via `stacker`/`psm`:** unnecessary once `lazyflow`
  and the two remaining bridge recursion sites are iterative.
- **Trampoline `for_each` in `klisp-lazyflow` plus a depth cap for `eval_map`:**
  more code than `tokio::spawn` and still leaves an arbitrary depth cap on
  `eval_map` terminal nesting.
- **Keep `MAX_PIPE_OPERATORS` hardcoded in `klisp` core:** keeps a
  host-policy constant baked into the language crate instead of alongside
  `fuel`, `max_depth`, and `budget` in `Limits` / `PipeLimits`.

## Consequences

- `klisp` core no longer hardcodes any target-calibrated stack constant.
- Valid pipes of arbitrary stage depth (subject to `MAX_PIPE_OPERATORS` and
  `PipeLimits` fuel/memory budgets) build, encode, decode, lower, run, and
  drop on 256 KiB debug threads across targets and `rustc` versions.
- Removing `MAX_PIPE_DEPTH` is a minor public API change in `klisp` (unreleased
  since `v0.1.0`; `MAX_PIPE_DEPTH` was added in ADR-011).
- `PipeVal` drops `head_depth` and `StageLink` operator-depth tracking (or
  keeps only `expanded_operators` and `heap_bytes`), simplifying `src/value.rs`.

## Measurement plan

- **G1 (Deep `merge`/`zip` lowering, snapshot round-trip, execution, and drop on 256 KiB):**
  `cargo test --manifest-path klisp-lazyflow/Cargo.toml deep_merge_and_zip_1000_on_256k_stack`
  builds, snapshot-encodes/decodes, lowers, collects, and drops 1,000 nested
  `merge` and 1,000 nested `zip` pipes on a 256 KiB debug thread without
  overflow.
- **G2 (Deep `flat_map`, `eval_map`, and `for_each` nesting on 256 KiB):**
  `cargo test --manifest-path klisp-lazyflow/Cargo.toml deep_runtime_nesting_on_256k_stack`
  runs 500+ levels of nested `flat_map`, `eval_map`, and `for_each` terminals
  on a 256 KiB debug thread without overflow (and bounded by `max_total_fuel`
  on infinite recursion).
- **G3 (No `MAX_PIPE_DEPTH` remaining; configurable `max_pipe_operators`):**
  `rg MAX_PIPE_DEPTH src/ klisp-lazyflow/` returns zero matches, and tests
  verify custom `max_pipe_operators` on `Limits`, `SourceLimits`, and
  `PipeLimits` overrides `DEFAULT_MAX_PIPE_OPERATORS` (16,384).
- **G4 (Full suites and strict clippy):** `cargo test --all-features`,
  `cargo test --no-default-features`, `cargo test --features io`,
  `cargo test --features pipe`, `cargo test --manifest-path klisp-lazyflow/Cargo.toml`,
  and `cargo clippy --all-targets --all-features -- -D warnings` (root and
  bridge) all pass with zero warnings.

## Tasks

- [x] T1 Pin `lazyflow 0.14.4` in `klisp-lazyflow/Cargo.toml` and `Cargo.lock`; add iterative `Drop for PipeVal` (plus `Value::Pipe` in `detach_owned_children`); make `Lowering::pipe`/`head` iterative with a post-order `Vec` worklist; isolate nested `StepResult::Pipe` terminals in `eval_io_func` via `tokio::spawn`
- [x] T2 Remove `MAX_PIPE_DEPTH`, `PipeVal` depth-cap enforcement, and bridge `inner_base`/`charge_nesting`; replace `MAX_PIPE_OPERATORS` with `DEFAULT_MAX_PIPE_OPERATORS = 16_384` and configurable `max_pipe_operators` on `Limits`, `SourceLimits`, and `PipeLimits` (after: T1)
- [x] T3 Replace `pipe_depth_cap.rs`, `flat_map_nesting_cap.rs`, `io_closure_nesting_cap.rs`, and `tests/common/mod.rs` with portable 256 KiB stack-safety tests (G1 1,000-deep `merge`/`zip` + snapshot round-trip, G2 500+ nested `flat_map`/`eval_map`/`for_each` + fuel-bounded infinite recursion); update `README.md` and `ADR-011` notes (after: T2)
- [x] G1 `cargo test --manifest-path klisp-lazyflow/Cargo.toml deep_merge_and_zip_1000_on_256k_stack` passes on a 256 KiB debug thread (after: T3)
- [x] G2 `cargo test --manifest-path klisp-lazyflow/Cargo.toml deep_runtime_nesting_on_256k_stack` passes on a 256 KiB debug thread (after: T3)
- [x] G3 `rg MAX_PIPE_DEPTH src/ klisp-lazyflow/` returns zero matches and custom `max_pipe_operators` tests pass on `Limits`, `SourceLimits`, and `PipeLimits` (after: T2, T3)
- [x] G4 Full suites (`--all-features`, `--no-default-features`, `--features io`, `--features pipe`, bridge) and strict clippy `-D warnings` (root and bridge) pass (after: T1, T2, T3, G1, G2, G3)
