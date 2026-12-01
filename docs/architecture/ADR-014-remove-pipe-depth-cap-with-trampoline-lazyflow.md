---
id: ADR-014
title: Remove MAX_PIPE_DEPTH via trampoline lazyflow and iterative bridge
status: proposed
date: 2026-12-01
status_date: 2026-12-01
summary: Pin lazyflow 0.14.4, make bridge lowering and nested terminals stack-safe, remove MAX_PIPE_DEPTH, supersede ADR-013
depends_on: [ADR-011, ADR-013]
supersedes: []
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
`SIGABRT` stack overflow. Meanwhile, `klisp` carries ~900 lines of
platform-calibrated child-process stack probes (`pipe_depth_cap.rs`,
`flat_map_nesting_cap.rs`, `io_closure_nesting_cap.rs`).

`lazyflow 0.14.4` (lazyflow ADR-006) replaced recursive pull futures and
nested factory closures with an iterative `PlanNode` graph and heap-stack
`PullDriver` trampoline. All `lazyflow` linear chains, `zip`, `chain`,
`timeout`, `concurrently`, and recursive `flat_map` now build, pull, and drop
in O(1) OS stack depth (verified on 256 KiB debug threads).

Only two OS-stack recursion sites remain in `klisp-lazyflow`:

1. `Lowering::pipe` / `Lowering::head` (`klisp-lazyflow/src/lib.rs:618`),
   which recurses on `PipeHead::Merge` and `PipeHead::Zip`.
2. `eval_io_func` (`klisp-lazyflow/src/lib.rs:331`) <->
   `run_terminal_with_state` (`klisp-lazyflow/src/lib.rs:1199`), which
   mutually recurse when an `eval_map` closure or `for_each` action runs a
   nested pipe terminal (`StepResult::Pipe`).

## Decision

1. **Pin `lazyflow 0.14.4`.** Update `klisp-lazyflow/Cargo.toml` from
   `lazyflow = "0.14.2"` to `lazyflow = "0.14.4"` (and update
   `klisp-lazyflow/Cargo.lock`).
2. **Iterative lowering in `klisp-lazyflow`.** Rewrite `Lowering::pipe` /
   `Lowering::head` to lower `PipeHead::Merge` and `PipeHead::Zip` sub-graphs
   iteratively with an explicit post-order `Vec` worklist, keeping pointer
   memoization (`lowered_inputs`), `reads_host_source` handling, and
   `PrefixPlans` unchanged.
3. **Stack-safe nested terminals (`eval_map` and `for_each`).** Eliminate
   OS-stack recursion across `eval_io_func` <-> `run_terminal_with_state` by
   running nested `StepResult::Pipe` terminals on a heap-allocated boundary
   (trampoline or `tokio::spawn` task; see Open question 1), so nested
   `eval_map` and `for_each` terminals execute in O(1) OS stack depth, bounded
   by existing `PipeLimits` (`max_total_fuel`, `max_memory_bytes`, `cancel`).
4. **Remove `MAX_PIPE_DEPTH` and supersede ADR-013.** Delete `MAX_PIPE_DEPTH`,
   `PipeVal::depth` / `head_depth` / `check_depth` depth-cap enforcement, and
   the bridge's `inner_base` / `charge_nesting` plumbing. `PipeVal` and
   `klisp-lazyflow` keep `MAX_PIPE_OPERATORS` (or a configurable `Limits`
   bound; see Open question 2) to bound DAG fan-out and lowering cost.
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

- **G1 (Deep `merge`/`zip` lowering and execution on 256 KiB):**
  `cargo test --manifest-path klisp-lazyflow/Cargo.toml deep_merge_and_zip_1000_on_256k_stack`
  builds, lowers, collects, and drops 1,000 nested `merge` and 1,000 nested
  `zip` pipes on a 256 KiB debug thread without overflow.
- **G2 (Deep `flat_map`, `eval_map`, and `for_each` nesting on 256 KiB):**
  `cargo test --manifest-path klisp-lazyflow/Cargo.toml deep_runtime_nesting_on_256k_stack`
  runs 500+ levels of nested `flat_map`, `eval_map`, and `for_each` terminals
  on a 256 KiB debug thread without overflow (and bounded by `max_total_fuel`
  on infinite recursion).
- **G3 (No `MAX_PIPE_DEPTH` remaining):** `rg MAX_PIPE_DEPTH src/ klisp-lazyflow/`
  returns zero matches.
- **G4 (Full suites and strict clippy):** `cargo test --all-features`,
  `cargo test --no-default-features`, `cargo test --features io`,
  `cargo test --features pipe`, `cargo test --manifest-path klisp-lazyflow/Cargo.toml`,
  and `cargo clippy --all-targets --all-features -- -D warnings` (root and
  bridge) all pass with zero warnings.

## Open questions

1. **Nested terminal stack isolation (`eval_map` and `for_each`):** should
   `eval_io_func` isolate nested `StepResult::Pipe` terminals via
   `tokio::spawn` (handles both `eval_map` and `for_each` in ~15 lines at O(1)
   OS stack, propagating cancellation/fuel via `Arc<StreamBudgetState>`), or
   trampoline `for_each` in `klisp-lazyflow` and keep a small depth cap only
   for `eval_map`?
2. **`MAX_PIPE_OPERATORS` placement:** keep `MAX_PIPE_OPERATORS` (16,384) as a
   constant in `klisp` core (as ADR-011 T9 set it), or move it into
   `Limits`/`PipeLimits` in this ADR (or a separate ADR)?
3. **Decode/encode nesting limit (`DEFAULT_MAX_NESTING = 100`):** with
   `MAX_PIPE_DEPTH` gone, a 1,000-deep `merge`/`zip` pipe encodes flat in the
   `"pipes"` node table (ADR-011 T8), which already stays at nesting depth <= 4.
   Confirm G1 also round-trips a 1,000-deep `merge`/`zip` through snapshot
   encode/decode.
