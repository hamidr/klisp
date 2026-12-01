---
id: ADR-013
title: Run-time pipe nesting limits
status: implementing
date: 2026-12-01
status_date: 2026-12-01
summary: The bridge charges pipes compiled by flat_map at run time against MAX_PIPE_DEPTH, failing the stream past it
depends_on: [ADR-011]
supersedes: []
superseded_by: []
---

# ADR-013: Run-time pipe nesting limits

## Context

ADR-011 caps the operator chain a pipe has when it is built or decoded at
`MAX_PIPE_DEPTH` (176), a quarter of the measured overflow point. It does
not see nesting that only appears while a pipe runs.

Two places compile a pipe during a run. The bridge's `FlatMap` lowering
evaluates the closure for each element and compiles the pipe it returns.
And an `eval_map` closure or a `for_each` action is an io function that may
itself run a pipe terminal (`(! (pipe/collect ...))`): `eval_io_func` sends
the `StepResult::Pipe` to `run_terminal_with_state`, which compiles that
pipe from base 0. Review S77 nested the second form 180 levels deep, each
level a depth-2 pipe, and overflowed a 2 MiB debug thread.

Pulls recurse, so while an inner pipe is being pulled, the stack
holds the outer chain's operators from the `flat_map` on, plus the inner
pipe's operators, plus those of any `flat_map` inside it. The run-time stack
depth is therefore about the sum of `depth()` along the active `flat_map`
path.

A closure that returns a pipe which itself `flat_map`s, recursively, aborts
the host on a 2 MiB thread at about 800 levels (ADR-011 review S28). For a
linear chain of `flat_map` stages, ADR-011's G3 measured the overflow at
917 in a debug build, inside `Machine::alloc` during the run;
`MAX_PIPE_DEPTH` comes from the smallest figure, 707, for nested `zip` and
`merge` while the bridge lowers them. ADR-011's Consequences name a separate ADR
as the owner of this gap.

## Decision

1. **One budget across run-time nesting.** Lowering carries a base depth.
   When `flat_map` compiles an inner pipe, the inner pipe must satisfy
   `base + inner.depth() <= MAX_PIPE_DEPTH`. There is no separate run-time
   cap: G3's probes already include run-time pull recursion (the linear
   `flat_map` figure, 917, is above the 707 the cap comes from), and each
   nesting level is charged at least 2 (a head and a `flat_map`), so the
   shared cap keeps at least its 4x margin. G3 below measures the nested
   shape to confirm it.
2. **An inner pipe is charged the whole outer depth.** The base passed to
   an inner pipe is the enclosing base plus the `depth()` of the whole pipe
   being compiled at that level (the root handed to `compile_nested`), even
   when the `flat_map` sits inside one of its `merge` or `zip` inputs: the
   operators above that input are on the stack too. This is O(1). It
   over-counts by at most the operators upstream of the `flat_map`, which
   errs toward refusing. A `merge` or `zip` inside an inner pipe is already
   counted by that pipe's `depth()`.
3. **Terminals run inside io closures are charged too.** When an
   `eval_map` closure or a `for_each` action runs a pipe terminal, that
   terminal's pipe is compiled with the base of the stage that called the
   closure (the same `base + root depth` a `flat_map` there would get),
   carried through the stream's shared state instead of restarting at 0,
   and refused the same way past `MAX_PIPE_DEPTH`.
4. **Past the cap, the stream fails.** The inner compile returns a
   `PipeError` ("flat_map nesting exceeds MAX_PIPE_DEPTH"). The terminal
   returns it as its error result, recorded with `push_error`
   (klisp-lazyflow/src/lib.rs:397), like other pipe errors. The stream
   stops and the host never aborts.
5. **No public signature change.** `compile_pipe` and
   `compile_pipe_with_state` keep their signatures and start the bridge's
   private `Lowering` (added by ADR-011 T9) with base 0. The base is a
   field of `Lowering`, so every internal recursion within one compile
   carries it: the `merge` and `zip` inputs as well as the `flat_map`
   lowering, which builds the inner pipe's `Lowering` with the raised base.
   Only the `flat_map` lowering raises it. The `Lowering` memo and prefix
   plans stay keyed by pointer, since the base is constant within one
   compile.

### Rejected alternatives

- **A separate run-time cap**: needs its own measurement, and the shared
  cap is already measured to cover run-time recursion.
- **Charging only the operators from the `flat_map` downstream**: exact,
  but it needs a per-position count during lowering, for a margin the
  shared cap already provides.
- **Running pulls on a growable stack (for example `stacker`)**: adds a
  dependency, and the recursion happens inside lazyflow's pulls, where the
  bridge has no hook.
- **Iterative nested pulls inside lazyflow**: removes the recursion at its
  source, but means redesigning lazyflow's pull model.
- **Keep documenting the limit**: any script can still abort the host.

## Consequences

- ADR-011's promise extends to run time: no pipe a klisp program builds,
  decodes or creates in a `flat_map` can overflow the host's stack, for
  hosts whose stack is at least the measured 2 MiB.
- A program that nests `flat_map` deeper than the cap now gets a stream
  error instead of an abort. Because the charge is conservative, the error
  can come up to one outer depth early.
- ADR-011's Consequences line on run-time nesting changes to say ADR-013
  closes it, once this ADR is implemented. The README pipe paragraph says
  the cap also covers run-time `flat_map` nesting.

## Measurement plan

- **G1 No abort.** `cargo test --manifest-path klisp-lazyflow/Cargo.toml
  given_a_closure_that_nests_flat_map_1000_deep` runs, on a 2 MiB thread,
  a klisp closure that recursively nests 1,000 levels, each a `map` over a
  `flat_map`, and gets the terminal's error result naming the nesting cap.
  Written first, it aborts before the change.
- **G2 At the cap.** `cargo test --manifest-path klisp-lazyflow/Cargo.toml
  given_flat_map_nesting_that_sums_to_the_cap` runs a pipe whose depth
  summed over its `flat_map` levels equals `MAX_PIPE_DEPTH` to completion.
- **G3 Margin measured.** The cap now refuses run-time nesting before it
  can overflow, so the margin is measured by stack size instead: the
  deepest run-time nesting the cap allows (`flat_map` and io-closure
  terminals at `MAX_PIPE_DEPTH`) runs on a thread of at most 512 KiB in a
  debug build, a 4x margin under 2 MiB. The ADR-011 measurement (`cargo
  test --manifest-path klisp-lazyflow/Cargo.toml --test pipe_depth_cap --
  --ignored measure`) still passes, treating a cap refusal as the end of a
  probe's search.
- **G5 Io-closure terminals.** `cargo test --manifest-path
  klisp-lazyflow/Cargo.toml given_io_closures_that_nest_pipe_terminals_1000_deep`
  runs, on a 2 MiB thread, an `eval_map` closure and a `for_each` action
  that each run a pipe terminal recursively 1,000 levels, and gets the
  terminal's error result naming the nesting cap. Written first, it aborts
  before the change.
- **G4 Suite.** `cargo test --all-features`, the bridge's tests and strict
  clippy over all features and targets (warnings denied) pass.

## Tasks

- [x] T1 Add a base-depth field to the bridge's `Lowering`, started at 0 by `compile_pipe` and `compile_pipe_with_state`; `flat_map` lowering compiles each inner pipe with `base + root depth` and fails the stream with a `PipeError` naming the nesting cap past `MAX_PIPE_DEPTH`; G1's test written first (it aborts before the change) and G2's test (`klisp-lazyflow/src/lib.rs`, `klisp-lazyflow/tests/`)
- [ ] T2 Measure the margin by stack size in the always-run suite (every ADR-011 G3 probe at `MAX_PIPE_DEPTH`, and the deepest run-time nesting the cap allows, run on a 512 KiB thread) and record the figures with build provenance (`klisp-lazyflow/tests/pipe_depth_cap.rs`, this ADR) (after: T1, T4)
- [ ] T3 Update ADR-011's Consequences line on run-time nesting to say ADR-013 closes it, and the README pipe paragraph to say the cap also covers run-time `flat_map` nesting (`docs/architecture/ADR-011-flat-pipe-chains-and-stage-fusion.md`, `README.md`) (after: T1)
- [ ] T4 Charge pipe terminals run inside `eval_map` closures and `for_each` actions with the calling stage's base, carried through the stream's shared state, refusing past `MAX_PIPE_DEPTH`; G5's test written first (`klisp-lazyflow/src/lib.rs`, `klisp-lazyflow/tests/`) (after: T1)
- [x] G1 Run `cargo test --manifest-path klisp-lazyflow/Cargo.toml given_a_closure_that_nests_flat_map_1000_deep` and verify a body error naming the cap on a 2 MiB thread, no abort (after: T1)
- [x] G2 Run `cargo test --manifest-path klisp-lazyflow/Cargo.toml given_flat_map_nesting_that_sums_to_the_cap` and verify the at-cap pipe runs to completion (after: T1)
- [ ] G3 Run the stack-size margin test and the ADR-011 measurement and verify the deepest allowed run-time nesting runs on at most 512 KiB and the measurement passes (after: T2)
- [ ] G5 Run `cargo test --manifest-path klisp-lazyflow/Cargo.toml given_io_closures_that_nest_pipe_terminals_1000_deep` and verify the terminal's error result names the cap, no abort (after: T4)
- [ ] G4 Run `cargo test --all-features`, the bridge's tests and strict clippy over all features and targets with warnings denied, and verify they pass (after: T1, T2, T3, T4, G1, G2, G3, G5)
