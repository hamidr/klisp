---
id: ADR-011
title: Flat pipe chains and stage fusion
status: implementing
date: 2026-11-30
status_date: 2026-11-30
summary: A linear pipe is one node with a stage list, walked by loops, encoded flat, fused per stateless run in lazyflow
depends_on: [ADR-009]
supersedes: []
superseded_by: []
---

# ADR-011: Flat pipe chains and stage fusion

## Context

ADR-009's `PipeVal` nests one `Arc<PipeVal>` per stage: `pipe/map` wraps
its upstream. A pipe built in a loop is therefore as deep as the loop ran,
and every pass over it recurses once per stage:

- klisp: `Drop`, `pipe_heap_bytes` (`src/value.rs`), `encode_journal_pipe`
  (`src/io.rs:1374`) and the artifact/snapshot codec (`src/artifact.rs`).
- The bridge: `compile_pipe_with_state` recurses per stage
  (`klisp-lazyflow/src/lib.rs:620`).
- lazyflow at run time: each operator wraps its child (`PullTryMap { child }`,
  `lazyflow/src/pipeline/operators.rs:45`), so a pull recurses per stage.

A 10,000-stage pipe overflowed a 2 MiB host thread. Commit f6fb557 stopped
the abort by refusing any chain over `MAX_PIPE_DEPTH` (256) stages, a
number chosen without measurement. The encodings also nest per stage, and
reading them back is capped at 100 levels of nesting (`SourceLimits`), so
a pipe of more than about 100 stages cannot be resumed from a journal or
snapshot today.

## Decision

1. **One node per linear run.** A linear pipe is one value: a head (a
   source, `merge` or `zip`) and an ordered list of stages. `pipe/map` and
   every other stage builtin append to the list instead of wrapping.
   Only `merge` and `zip` nest, one level per combinator. The list is a
   shared, append-only chain behind `Arc`: each stage links to the one
   before it, appending is O(1) and earlier pipes share their prefix.
   A `stages()` iterator yields the stages in order, and the chain's
   `Drop` is iterative.
2. **Every klisp pass over a pipe is a loop.** Drop, memory accounting,
   journal encoding, the artifact and snapshot codec and the depth count
   iterate over the stage list; none recurses per stage.
3. **Flat encoding.** Journals, snapshots and artifacts encode a linear run
   as one `("chain" head [stage ...])` form, so encoded nesting tracks
   combinators, not stages. Decoding still accepts ADR-009's nested form
   within the existing nesting cap. Nothing has been released, and no
   stored corpus holds a pipe, so no other compatibility path is needed.
4. **The bridge fuses stateless runs.** `klisp-lazyflow` lowers each
   maximal run of consecutive `map`, `filter` and `filter_map` stages into
   one lazyflow operator that applies them in a loop per element. Every
   other stage stays its own operator. Lowering iterates over the stage
   list.
5. **The cap counts what still recurses.** `MAX_PIPE_DEPTH` bounds the
   lazyflow operator chain after fusion: unfused stages plus combinator
   nesting. A fused run counts as one. Its value is set from G3's
   measurement, not chosen: a `zip` or `merge` nesting of depth 707
   overflows a 2 MiB thread in a debug build, the shallowest of every
   probed stage kind and head, so `MAX_PIPE_DEPTH` is 176.

### Rejected alternatives

- **Keep the 256-stage cap only**: unmeasured, and it refuses long
  stateless pipelines that fusion runs in one operator.
- **Make the cap a host setting**: a host on a bigger stack can raise it,
  and a host that raises it too far aborts again.
- **Iterative klisp walkers over the nested shape, no fusion**: klisp
  stops overflowing, but lazyflow still pulls once per stage at run time,
  in a crate klisp does not control.
- **Keep nested encoding**: a pipe deeper than the decode nesting cap can
  never be resumed.
- **A flat `Arc<Vec<Stage>>` copied on append**: the previous pipe is
  usually still referenced from the VM stack, so a loop building n stages
  copies O(n^2) elements, uncharged to fuel.
- **A flat `Vec` with copies charged to fuel**: a long loop-built pipe
  fails on fuel instead of being slow, which still refuses a legitimate
  pipeline.

## Consequences

- `PipeVal` changes shape, a breaking change to ADR-009's public AST; the
  bridge is its only consumer today.
- Fused stages share one operator, so lazyflow sees fewer operators.
  Per-element fuel and memory accounting stay as ADR-009 defined them.
- Within a fused run, stages run element by element per chunk, so when two
  elements fail in different stages of one chunk the surfaced error can
  differ from per-stage lowering.
- `pipe/flat_map`, `pipe/take_while` and the timed stages stay unfused,
  and each still costs one level of run-time recursion.
- `MAX_PIPE_DEPTH` bounds only the nesting a pipe has when it is built or
  decoded. A `pipe/flat_map` closure that returns pipes which themselves
  `flat_map` nests at run time, unseen by the count, and about 800 such
  levels still abort the host on a 2 MiB thread. Decision 5's guarantee
  covers built and decoded pipes only; a separate ADR on run-time nesting
  limits owns the rest.
- G3 measured, in a debug build on a 2 MiB thread, the operator depth at
  which lowering plus a run first overflows: 707 for nested `zip` or
  `merge`, which overflow while the bridge lowers them (its head and
  chain compilers recurse once per combinator), against 917 for
  `flat_map`, the worst linear stage, and 2,510 for `take`. Depth counts
  `depth()`, so 707 is 706 combinators over a `once` head. The probed heads
  (`from_list`, `once`, a host source) do not move the figure; `iterate`,
  `unfold` and `empty` were not probed. Measured on aarch64-darwin against
  lazyflow 0.14.3.
  `MAX_PIPE_DEPTH` is 176, a quarter of 707; the 256 that f6fb557 chose
  was over a third.

## Measurement plan

- **G1 Long stateless pipe.** `cargo test --features pipe
  given_a_10000_stage_map_pipe` builds, steps, encodes, decodes and drops a
  10,000-stage `pipe/map` chain on a 2 MiB thread without refusal or
  overflow.
- **G2 Bridge fusion.** `cargo test --manifest-path klisp-lazyflow/Cargo.toml
  fused_run` runs a 10,000-stage `map`/`filter` pipe end to end on a 2 MiB
  thread and asserts the lowered chain has one operator for the run.
- **G3 Cap measured.** A test prints the unfused-stage count at which
  lowering plus a run overflows a 2 MiB thread in a debug build;
  `MAX_PIPE_DEPTH` is at most a quarter of it, recorded in this ADR.
  `cargo test --manifest-path klisp-lazyflow/Cargo.toml --test
  pipe_depth_cap -- --ignored measure` runs it and asserts the quarter.
- **G4 Resume.** `cargo test --features pipe
  given_a_300_stage_pipe_when_snapshotted` encodes a 300-stage pipe into a
  journal and `IoCache` snapshot and resumes from both.
- **G5 Nested decode.** A test decodes ADR-009's nested encoding of a
  10-stage pipe into the flat form.
- **G6 Suite.** `cargo test --all-features`, the bridge's tests and
  strict clippy over all features and targets (warnings denied) pass.

## Tasks

- [x] T1 Reshape `PipeVal` to a head plus a shared append-only stage chain behind `Arc`, with a `stages()` iterator and an iterative `Drop`; stage builtins append, and every consumer (encoders, codec, the bridge) is adapted to compile and pass unchanged in behavior (`src/value.rs`, `src/builtins.rs`, `src/io.rs`, `src/artifact.rs`, `klisp-lazyflow/src/lib.rs`, `README.md`)
- [x] T2 Make `pipe_heap_bytes` and the depth count loops over `stages()` (`src/value.rs`, `src/builtins.rs`) (after: T1)
- [x] T3 Encode a linear run as one `("chain" head [stage ...])` form in journals, snapshots and artifacts with iterative encoders, and decode both the flat form and ADR-009's nested form (`src/io.rs`, `src/artifact.rs`, `README.md`) (after: T2)
- [x] T4 Lower a pipe in the bridge by iterating over the stage list, one operator per stage (`klisp-lazyflow/src/lib.rs`) (after: T1)
- [x] T5 Fuse each maximal run of `map`, `filter` and `filter_map` stages into one lazyflow operator applying them in a loop per element (`klisp-lazyflow/src/lib.rs`) (after: T4)
- [x] T6 Make the depth count follow the post-fusion operator chain: unfused stages plus combinator nesting, a fused run counted as one (`src/value.rs`, `src/builtins.rs`, `tests/runtime_chains.rs`) (after: T2, T5)
- [x] T7 Add the cap measurement test, set `MAX_PIPE_DEPTH` to at most a quarter of the measured overflow count, and record the figure in this ADR (`src/value.rs`, `tests/`, this ADR) (after: T6)
- [x] G1 Run `cargo test --features pipe given_a_10000_stage_map_pipe` and verify the 10,000-stage chain builds, steps, encodes, decodes and drops on a 2 MiB thread (after: T3, T6)
- [x] G2 Run `cargo test --manifest-path klisp-lazyflow/Cargo.toml fused_run` and verify a 10,000-stage `map`/`filter` pipe runs on a 2 MiB thread with one operator for the run (after: T5, T6)
- [ ] G3 Run the cap measurement test and verify `MAX_PIPE_DEPTH` is at most a quarter of the printed overflow count and the figure is recorded in this ADR (after: T7)
- [x] G4 Run `cargo test --features pipe given_a_300_stage_pipe_when_snapshotted` and verify resume from the journal and the `IoCache` snapshot (after: T3)
- [x] G5 Run the nested-decode test and verify ADR-009's nested encoding of a 10-stage pipe decodes into the flat form (after: T3)
- [ ] G6 Run `cargo test --all-features`, the bridge's tests and strict clippy over all features and targets with warnings denied, and verify they pass (after: T7, G1, G2, G3, G4, G5)
