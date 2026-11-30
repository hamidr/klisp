---
id: ADR-011
title: Flat pipe chains and stage fusion
status: accepted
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
   measurement, not chosen.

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
- `pipe/flat_map`, `pipe/take_while` and the timed stages stay unfused,
  and each still costs one level of run-time recursion.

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
- **G4 Resume.** `cargo test --features pipe
  given_a_300_stage_pipe_when_snapshotted` encodes a 300-stage pipe into a
  journal and `IoCache` snapshot and resumes from both.
- **G5 Nested decode.** A test decodes ADR-009's nested encoding of a
  10-stage pipe into the flat form.
- **G6 Suite.** `cargo test --all-features`, the bridge's tests and
  strict clippy over all features and targets (warnings denied) pass.
