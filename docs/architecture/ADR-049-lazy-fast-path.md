---
id: ADR-049
title: Lazy fast path with a static per-program lazy flag and cheaper checks
status: implementing
date: 2026-12-11
status_date: 2026-12-11
summary: Skip every lazy check in programs with no MakeLazy op, then cheapen builtin-call checks for programs that use 'expr
depends_on: [ADR-048]
supersedes: []
superseded_by: []
---

# ADR-049: Lazy fast path with a static per-program lazy flag and cheaper checks

## Context

ADR-048-unified-syntax-v2-and-lazy-expressions added `Value::Lazy` and
transparent forcing. The VM now checks for lazy values on every builtin call
and deep-walks values at host and command boundaries, in every program:

- Every builtin call runs `force_builtin_args_on_stack`, which is
  `#[cold] #[inline(never)]` yet always called (`src/eval.rs:2442`,
  `src/eval.rs:3345`, `src/eval.rs:3472`, defined at `src/eval.rs:2506`).
- Command arguments (`src/eval.rs:2477`) and top-level return and failure
  values (`src/eval.rs:1625`, `1641`, `1681`, `1695`) run `contains_lazy`, a
  traversal linear in the size of the value (`src/eval.rs:443`).
- Op handlers (`JumpIfFalse`, `GetField`, callee resolution, `match`
  scrutinees, the builtin loop frames) also test for `Value::Lazy`, but only
  on their type-mismatch branch (for example `src/eval.rs:3173`,
  `src/eval.rs:3061`), so an eager script never reaches them.
- A lazy value is only created by `Op::MakeLazy` (`src/eval.rs:2929`).
  `LazyVal::new` is `pub(crate)` (`src/value.rs:1153`); command results, pure
  host functions and pipe sources carry only host-built values; `IoCache`
  restores thunks only into the program whose chunk digest matches the
  snapshot (`src/io.rs:1404`).
- `Program` is built in three places: `Program::new_single`
  (`src/eval.rs:162`), `Program::from_bytecode` (artifact load) and the module
  build (`src/module.rs:1502`), where all exports share one chunk set.

## Demand

Eager scripts, the common case, pay for lazy values they never create.
Measured on 2026-12-11, 0.14.0 (`e3e2744`) against 0.15.0 (`084d925`), back to
back on one machine, each from its own worktree:

```
KLISP_RUN_BENCH=1 nix develop -c cargo bench --bench function_cost -- 'vm/|call/' --warm-up-time 1 --measurement-time 3
```

| Benchmark | 0.14.0 | 0.15.0 | Change |
| --- | --- | --- | --- |
| `vm/closure_calls_10k` | 928 us | 1060 us | +14% |
| `vm/loop_sum_10k_dispatch` | 480 us | 509 us | +6% |
| `vm/record_reads_10k` | 613 us | 639 us | +4% |
| `vm/fib_20_non_tail_calls` | 1.967 ms | 2.035 ms | +3% |

ADR-048 gate G4 allows at most 5% eager regression and names a design revisit
as the response to exceeding it. Read as a median across benchmarks, the gate
passed at about +4% while `closure_calls` regressed 14%. Left unmet, every
host calling closures pays that cost for a feature its scripts do not use,
which contradicts ADR-048's own stated bound.

Caveat: between the two releases `Value` changed only by gaining the `Lazy`
variant (`git diff e3e2744 084d925 src/value.rs`), but 0.15.0 also changed
surface syntax and builtin names, and adding a variant can change match and
drop code generation. Part of the gap may not come from lazy checks. Gate G1
settles this first.

## Objective

Every eager benchmark, taken individually, is within 5% of 0.14.0 measured
back to back. This meets the Demand because it holds each eager workload, not
their median, to ADR-048's stated bound.

Second objective, for scripts that use `'expr`: a script whose only lazy
expression never runs is within 5% of its eager twin.

## Decision

1. **Attribution first.** On a throwaway branch, stub out every lazy check and
   benchmark against 0.14.0. If `closure_calls` does not return to within 5%,
   the remaining gap is investigated separately; this decision alone cannot
   meet the Objective.
2. **Static lazy flag (A).** A program records at construction whether any of
   its chunks contains `MakeLazy`. The flag covers the whole chunk set,
   including a module's shared chunks, so one `'expr` in a module puts every
   export on the checked path. Chunks and the flag live in one type that
   computes the flag when built, so no `Program` constructor can omit it. The
   flag is derived at load, so the artifact format does not change.
3. **Every lazy check an eager script reaches is gated by the flag:**
   builtin argument forcing, the pipe-terminal deep check, command arguments,
   top-level return and failure values, and the deep-force entries. Each site
   gets a test that an eager program skips it and a lazy program still
   forces. The op handlers' checks on type-mismatch branches stay ungated,
   since eager scripts never reach them.
4. **Inline tag test at builtin calls (C1).** In programs with the flag set,
   a shallow inline check for a top-level `Lazy` argument guards the
   out-of-line forcing path; pipe terminals still take the deep check.
5. **Boundary walks stay (C2 deferred).** Types cannot rule out lazy values
   inside containers (`[int]` may hold `'(+ 1 2)`), so no cheap sound skip
   exists. The candidate, a per-container "may contain lazy" mark, is taken up
   only if the large-container benchmark shows the walk matters.

### Rejected alternatives

- **Dynamic per-run flag (B)**: set on `MakeLazy` or `IoCache` restore; finer
  than A, but soundness rests on listing every entry path, and a missed one
  hands the host an unforced lazy value. C serves the lazy-using case instead.
- **Per-export reachability for the flag**: finer for modules, but needs a
  reachability pass; modules that use `'expr` are what C serves.
- **Flag computed at each `Program` construction site**: a future
  constructor could forget it, turning a speedup into a correctness bug.
- **Type-directed skip of boundary walks**: only saves scalars, which already
  return in O(1).
- **Keeping the median reading of G4**: it let a 14% regression pass.

## Consequences

- One `'expr` anywhere in a program or module returns all of it to the
  checked path; C1 bounds that cost but does not remove it.
- Correctness now depends on the flag invariant: no lazy value exists at run
  time in a program without `MakeLazy`. A future path that creates lazy values
  another way must set the flag.
- The invariant also relies on a `Func` running only under the program that
  created it. `CompiledFn::apply_func` and `step_func` (`src/lib.rs:1268`)
  accept a host-supplied `Func` without checking its origin; this is already
  required for chunk indices to be meaningful, and now also for forcing.
- Host-boundary walks remain linear in value size for programs that use
  `'expr`.
- The per-benchmark reading replaces the median reading of ADR-048 gate G4
  for eager workloads.

## Measurement plan

- G1 Attribution: with all lazy checks stubbed out on a throwaway branch, the
  benchmark command in Demand shows `vm/closure_calls_10k` within 5% of
  0.14.0, back to back. Failing this stops item 2 pending investigation.
- G2 Eager parity: the same command shows every `vm/` and `call/` benchmark
  individually within 5% of 0.14.0, back to back, plus a new benchmark that
  returns a large container.
- G3 Flag invariant: `cargo test` passes per-site tests showing an eager
  program skips each gated check and a lazy program still forces at each; a
  test covers all three `Program` construction paths (single, artifact load,
  module).
- G4 Lazy-using scripts: new variants of `closure_calls` and `loop_sum` with
  one unused `'expr` are each within 5% of their eager twin, back to back.
- G5 No regressions: `scripts/gates.sh` passes, including the call-graph gate
  and `klisp-spec`.

## Tasks

- [ ] T1 Add benchmarks: a large-container return, and `closure_calls` and `loop_sum` variants holding one unused `'expr`
- [ ] T2 Bundle chunks and the lazy flag in one type that computes the flag at construction, used by all three `Program` paths, with a test per path (after: G1)
- [ ] T3 Gate builtin argument forcing and the pipe-terminal deep check behind the flag, with a skip test and a still-forces test per site (after: T2)
- [ ] T4 Gate command-argument and top-level return and failure deep checks behind the flag, with a skip test and a still-forces test per site (after: T3)
- [ ] T5 Add the inline shallow tag test in front of the out-of-line forcing path at builtin calls (after: T4)
- [x] G1 Attribution: with all lazy checks stubbed out on a throwaway branch, the Demand benchmark command shows `vm/closure_calls_10k` within 5% of 0.14.0, back to back
- [ ] G2 Eager parity: every `vm/` and `call/` benchmark, plus the large-container return, individually within 5% of 0.14.0, back to back (after: T1, T4)
- [ ] G3 Flag invariant: `cargo test` passes the per-site tests and the three-path construction test (after: T4)
- [ ] G4 Lazy-using scripts: the `closure_calls` and `loop_sum` `'expr` variants each within 5% of their eager twin, back to back (after: T1, T5)
- [ ] G5 No regressions: `scripts/gates.sh` passes, including the call-graph gate and `klisp-spec` (after: T5)
