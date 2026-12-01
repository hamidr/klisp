---
id: ADR-013
title: Run-time pipe nesting limits
status: accepted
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

`pipe/flat_map` is the only place a pipe is compiled during a run. The
bridge's `FlatMap` lowering (klisp-lazyflow/src/lib.rs:804) evaluates the
closure for each element and calls `compile_pipe_with_state` on the pipe it
returns. Pulls recurse, so while an inner pipe is being pulled, the stack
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
3. **Past the cap, the stream fails.** The inner compile returns a
   `PipeError` ("flat_map nesting exceeds MAX_PIPE_DEPTH"). The terminal
   returns it as its error result, recorded with `push_error`
   (klisp-lazyflow/src/lib.rs:397), like other pipe errors. The stream
   stops and the host never aborts.
4. **No public signature change.** `compile_pipe` and
   `compile_pipe_with_state` keep their signatures and call a private
   `compile_nested` with base 0. Every internal recursion goes through
   `compile_nested` and carries the base: the `merge` and `zip` inputs
   (klisp-lazyflow/src/lib.rs:756-774) as well as the `flat_map` lowering.
   Only the `flat_map` lowering raises it.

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
  a klisp closure that recursively `flat_map`s 1,000 levels and gets a body
  error naming the nesting cap. Written first, it aborts before the change.
- **G2 At the cap.** `cargo test --manifest-path klisp-lazyflow/Cargo.toml
  given_flat_map_nesting_that_sums_to_the_cap` runs a pipe whose depth
  summed over its `flat_map` levels equals `MAX_PIPE_DEPTH` to completion.
- **G3 Margin measured.** The ADR-011 measurement (`cargo test
  --manifest-path klisp-lazyflow/Cargo.toml --test pipe_depth_cap --
  --ignored measure`) gains a run-time `flat_map` nesting probe, and its
  overflow figure is still at least `4 * MAX_PIPE_DEPTH`.
- **G4 Suite.** `cargo test --all-features`, the bridge's tests and strict
  clippy over all features and targets (warnings denied) pass.
