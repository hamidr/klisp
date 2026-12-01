---
id: ADR-011
title: Flat pipe chains and stage fusion
status: implemented
date: 2026-11-30
status_date: 2026-12-01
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
3. **Flat encoding.** Journals, snapshots and artifacts encode a pipe as
   one node table, `("pipes" [node ...] root)`. Each node is one linear
   run, `("chain" head [stage ...])` or a bare head, and a `merge` or `zip`
   head names its inputs by the index of an earlier node. Encoded nesting
   is therefore constant at any pipe depth, so every pipe the builtins
   accept fits the text nesting cap (`SourceLimits`, 100). The writers walk
   the pipe iteratively and write structurally equal nodes once, keyed by
   each node's encoded form with its inputs already turned into indices,
   so sharing never multiplies the text and the encoding depends only on
   the pipe's structure, not on which `Arc`s happen to be shared. A node
   may also be `("extend" i [stage ...])`, node i's pipe with more stages:
   the writer emits a stage prefix as its own node where two or more
   written chains continue past it, so pipes that extend one long prefix
   write it once. Where prefixes branch depends only on structure, so the
   output stays canonical. A snapshot paused on a pipe terminal writes the
   pipe once: the pending command's arguments are rebuilt from it on
   restore instead of being written a second time. The decoder builds
   nodes in order, refuses a reference to a missing or later node, and
   checks every node with `check_limits` (depth and expanded operators). It still accepts the tree forms
   (ADR-009's nested form and a tree of `chain` forms) within the nesting
   cap. Nothing has been released, and no stored corpus holds a pipe, so
   no other compatibility path is needed.
4. **The bridge fuses stateless runs.** `klisp-lazyflow` lowers each
   maximal run of consecutive `map`, `filter` and `filter_map` stages into
   one lazyflow operator that applies them in a loop per element. Every
   other stage stays its own operator. Lowering iterates over the stage
   list.
5. **The cap counts what still recurses.** `MAX_PIPE_DEPTH` bounds the
   lazyflow operator chain after fusion: unfused stages plus combinator
   nesting. A fused run counts as one. Its value is set from G3's
   measurement, not chosen: a `zip` nesting of depth 895 overflows a
   2 MiB thread in a debug build, the shallowest of every probed stage
   kind and head that the cap does not refuse first, so `MAX_PIPE_DEPTH`
   is 176, under a quarter of it. (Later superseded by ADR-014: once
   `lazyflow 0.14.4` and iterative bridge lowering/spawned nested terminals
   eliminated OS-stack recursion, `MAX_PIPE_DEPTH` was removed and
   `MAX_PIPE_OPERATORS` was replaced with `DEFAULT_MAX_PIPE_OPERATORS` and
   made configurable via `Limits`, `SourceLimits`, and `PipeLimits`.)
6. **A second cap bounds the expanded size.** Starting a pipe builds one
   operator chain per use of an input, so a `merge` of one input with
   itself, nested n deep, costs 2^n even at a small depth. The bridge
   lowers each distinct input once per compile, keyed by pointer, and
   clones the lowered lazyflow `Pipe` for every further use. A subtree
   that contains a host `Source` head is not memoized: it is lowered per
   use, so each use calls the source factory, as ADR-009 defines, and a
   single-use source pipe is never cloned. Each distinct pipe's lowering
   plan (its fused-step runs, shared by reference) is cached by pointer
   too, so lowering a source-reading input again costs O(its operators),
   not O(its stages) (T11). Lowering then costs O(distinct stages) plus
   O(expanded operators), already paid for in fuel, text size or the cap;
   T10 extends the stage term to inputs that share only a stage prefix. What stays
   expanded is the run-start cost, one unit per post-fusion operator. Each `PipeVal` caches, at
   construction and in O(1) like its depth, the operator count lowering
   builds (its own operators plus every input's count, saturating) and its
   heap bytes counted the same way. Builtins and the decoder refuse a pipe
   whose count passes `MAX_PIPE_OPERATORS`, set from G9's measurement:
   the slowest probed shapes, a self-merge and a merge of source-headed
   pipes each one `map` past the previous, reach their first element in
   1.9 to 2.7 us of start-up CPU per operator in a debug build, so 36,764
   or more operators start in 100 ms, and `MAX_PIPE_OPERATORS` is 16,384,
   under half of that.
   Heap accounting reads the cached bytes, and `PipeVal` equality walks
   each distinct pair of inputs once, so neither expands shared inputs.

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
- **A tree of `chain` forms** (this ADR's first encoding): merge and zip
  still nest 1 to 2 levels each, so 48 nested merges (depth 49, far under
  the cap) failed to decode with `TooDeep`.
- **A pipe-scoped nesting allowance in the decoders**: the whole text
  passes a deeper pre-scan, the parser must recurse about 460 levels, and
  journals hold pipes as plain tuples, so non-pipe data is easy to leave
  uncapped.
- **Lowering `MAX_PIPE_DEPTH` to fit the tree encoding**: the encoding, not
  the stack, would set the limit, cutting G3's budget about 3x.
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
- Closure work inside a fused run is metered per call, at 2 fuel for an
  identity closure, so the per-call limit never bounds a long run; only
  the stream's `max_total_fuel` does. With the default (16,000,000), a
  merge at the operator cap of long `map` pipes runs about 4 s of
  debug-build CPU before the stream fails (review S53: `Collect` stopped at
  16,000,002 fuel after 4.06 s). Hosts that need a tighter bound lower
  `max_total_fuel`; a per-step fuel floor was not adopted.
- Journal command arguments carry the node table, so a host reading
  `to_journal_command` sees indices instead of nested inputs. Because nodes
  are keyed by structure, a pipe rebuilt from values restored out of a
  snapshot encodes the same as the original, so replay comparison is
  unaffected. Keying by `Arc` identity was tried first and broke replay
  after a snapshot restore.
- A pipe that ran before may now be refused for its expanded size even
  though its depth is small; the refusal is a body error at the builtin.
- `pipe/flat_map`, `pipe/take_while` and the timed stages stay unfused,
  and each still costs one level of run-time recursion.
- ADR-013 closes run-time nesting: pipes that `pipe/flat_map` compiles,
  and pipe terminals run inside `eval_map` closures and `for_each` actions,
  are charged against `MAX_PIPE_DEPTH`, and past it the stream fails with a
  cap error instead of aborting the host.
- ADR-014 subsequently removed `MAX_PIPE_DEPTH` (and superseded ADR-013)
  after pinning `lazyflow 0.14.4`, making `PipeVal::drop` and bridge
  lowering iterative, and isolating nested terminals via `tokio::spawn`,
  and replaced hardcoded `MAX_PIPE_OPERATORS` with
  `DEFAULT_MAX_PIPE_OPERATORS` configurable via `Limits`, `SourceLimits`,
  and `PipeLimits`.
- G3 measured, in a debug build on a 2 MiB thread, the operator depth at
  which lowering plus a run first overflows: 895 for nested `zip` and
  1,390 for nested `merge`, which overflow while the bridge lowers them
  (its head and chain compilers recurse once per combinator), against 998
  for `take_while`, the worst linear stage, and 2,510 for `take`.
  `flat_map` probes never overflow: ADR-013's run-time nesting charge
  refuses them at 176. Depth counts `depth()`, so 895 is 894 combinators
  over a `once` head. The probed heads (`from_list`, `once`, a host
  source) do not move the figure; `iterate`, `unfold` and `empty` were not
  probed. Measured on aarch64-darwin with rustc 1.100.0 against lazyflow
  0.14.3, at ADR-013 T2.
  `MAX_PIPE_DEPTH` is 176, under a quarter of 895; the 256 that f6fb557
  chose was over a third of the figure then measured. The figure moves
  with the code: it fell to 674 at 4f40979 unnoticed, so ADR-013 G3 now
  runs every probe at the cap on a 512 KiB thread in the always-run
  suite.
- G9 measured, in a debug build after memoized lowering, the start-up CPU
  from `run_terminal` to the first element per expanded operator at about
  32,768 operators, on one reused current-thread runtime with a paused
  clock so timer waits cost no wall time: 2.1 to 2.3 us for a self-merge
  (1.9 to 2.7 us on a fresh runtime per run), 0.7 us for a self-zip, 0.9 us
  for a self-merge over `throttle`, `timeout` and `delay_by(0)`, 0.8 us for
  a merge of `once` heads, and 0.3 to 0.5 us for merges of `take`, `map`,
  `zip`, `throttle`, `timeout` or `delay_by` inputs, and 1.5 us for a merge
  of uses of one 10,000-stage `map` pipe over a host source that ends at
  once (each use calls the factory; the source yields nothing, so no
  closure runs), and, for a merge of pipes each one `map` past the previous
  (T13), 1.9 us over `once` heads and 2.4 to 2.5 us over that host source.
  At the cap of 16,384, over four starts each and across the runs of
  T13 and review S66, the source-headed chained merge starts in at most
  44 ms, a self-merge in at most 43 ms, the `once`-headed chained merge in
  at most 34 ms, the source-headed merge in at most 37 ms and every other
  shape in at most 14 ms; single runs vary by up to about 25%. Tearing a
  started pipe down costs about as much again (a self-merge at the cap,
  54 ms): `merge` spawns one task per input and aborts them on drop, and a current-thread runtime drops the
  aborted tasks only on its next `block_on`. A host that starts pipes back
  to back without letting the runtime run in between pays that teardown
  inside the next start, so four undrained self-merge starts at the cap
  took 32, 58, 70 and 77 ms. Memoizing lowering took a merge of 1,000 uses
  of one 10,000-stage `map` pipe from 368 ms to 1 to 2 ms. Caching each
  distinct pipe's lowering plan took 8,191 uses of one source-headed
  10,000-stage `map` pipe, lowered per use, from 3.0 s to 6 to 8 ms.
  Planning per shared stage prefix (T10) took a merge of 1,000 one-take
  extensions of one 10,000-stage `map` prefix from 323 ms to 4.2 ms, and
  5,461 of them (at the cap) from 1.72 s to 15 ms; source-headed, from
  293 ms to 3.6 ms and from 1.62 s to 12.9 ms, one factory call per use.
  Marking every planned link costs about 2 ms per 10,000-stage pass: 1,000
  uses of one shared 10,000-stage pipe now lower in 2.5 ms (0.5 ms
  before), 8,191 source-headed uses in 9.1 ms (7.4 ms before). T10's
  extend nodes took the snapshot of those 1,000 extensions from
  720,119,856 bytes to 795,942 (journal 463,935). Writing a pending pipe
  terminal's pipe once (T12) took that snapshot from 795,942 bytes to
  332,029; the pending command's arguments are rebuilt from the pipe with
  `to_journal_command` on restore.
  Holding fused runs as persistent segment lists (T13) took a merge of
  8,191 pipes, each one `map` past the previous, from 454 ms and an
  811 MB heap peak to 24 ms and 5.8 MB to lower; source-headed, from
  436 ms to 20 ms, one factory call per use.
  Measured on aarch64-darwin against lazyflow 0.14.3 by the ignored test
  `measure_run_start_time_per_expanded_operator` in
  `klisp-lazyflow/tests/pipe_operator_cap.rs`.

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
- **G7 Resume at the cap.** `cargo test --features pipe
  given_a_pipe_of_nested_merges_at_the_cap` and `..._nested_zips_at_the_cap`
  snapshot a pipe of `MAX_PIPE_DEPTH` depth mid-run and resume it from the
  journal and the `IoCache` snapshot.
- **G8 Shared inputs.** `cargo test --features pipe
  given_a_merge_of_one_shared_input_nested_40_deep` encodes the pipe in
  text linear in its node count at 4 to 40 levels. At 8 levels, under the
  operator cap, it decodes and finds the input shared; at 40 levels G9
  shows decode refuses it.
- **G9 Expanded size.** A test measures start-up CPU time (lowering plus
  the first element, timer waits and closure evaluation excluded, the
  latter metered by fuel) per post-fusion operator in a
  debug build, over shapes that include timer stages, on a reused tokio
  runtime as hosts run it, and `MAX_PIPE_OPERATORS` is set so a pipe at
  the cap starts in under 100 ms, recorded in this ADR. A merge of 1,000
  uses of one 10,000-stage `map` pipe lowers in under 100 ms (memoized). A
  merge of two uses of one single-use host source calls the factory twice
  and yields both runs, and 8,191 uses of one source-headed
  10,000-stage `map` pipe lower in under 100 ms. A merge of 8,191 pipes,
  each one `map` past the previous, lowers in under 100 ms `once`- and
  source-headed, one factory call per use, and with a heap peak under
  16 MiB. `cargo test --features pipe
  given_a_self_merge_nested_past_the_operator_cap` is refused at the
  builtin and at decode, and `heap_bytes` on it returns in O(1).
- **G10 Shared prefix.** `cargo test --features pipe
  given_pipes_that_extend_one_long_prefix` and `cargo test --manifest-path
  klisp-lazyflow/Cargo.toml --test pipe_operator_cap
  pipes_that_extend_one_long_prefix` together encode 1,000 pipes, each one
  distinct stage past a shared 10,000-stage prefix, in text linear in
  1,000 + 10,000 stages, decodes them with the prefix shared, and lowers
  their merge in under 100 ms; a merge at the operator cap of such
  extensions (5,461) also lowers in under 100 ms.
- **G11 One copy per snapshot.** `cargo test --features pipe
  given_a_snapshot_pending_on_a_pipe_terminal_when_written` finds the
  pipe's table once in the snapshot text, restores it, and resumes and
  replays as before.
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
- [x] G3 Run the cap measurement test and verify `MAX_PIPE_DEPTH` is at most a quarter of the printed overflow count and the figure is recorded in this ADR (after: T7)
- [x] G4 Run `cargo test --features pipe given_a_300_stage_pipe_when_snapshotted` and verify resume from the journal and the `IoCache` snapshot (after: T3)
- [x] G5 Run the nested-decode test and verify ADR-009's nested encoding of a 10-stage pipe decodes into the flat form (after: T3)
- [x] T8 Encode a pipe as one node table `("pipes" [node ...] root)` with merge/zip inputs as earlier-node indices, written iteratively with structurally equal nodes written once, in journals, snapshots and artifacts; decode it bottom-up with index checks and `check_depth`, keep decoding the tree forms; `ARTIFACT_VERSION` stays 1, because the decoder still reads every earlier pipe form and a bump would refuse v0.1.0 artifacts (`src/io.rs`, `src/artifact.rs`, `README.md`) (after: T3, T7)
- [x] T9 Cache an expanded operator count and heap bytes on `PipeVal` at construction (saturating), refuse past `MAX_PIPE_OPERATORS` at the builtins and decode, make `pipe_heap_bytes` and `PipeVal` equality O(1) on shared inputs, and measure the cap (`src/value.rs`, `src/builtins.rs`, `src/artifact.rs`, `klisp-lazyflow/tests/`, `README.md`) (after: T8)
- [x] G9 Run the operator-cap measurement and refusal tests and verify the cap lowers in under 100 ms and the self-merge is refused at the builtin and at decode (after: T9, T11, T13)
- [x] T11 Cache each distinct pipe's lowering plan (fused-step runs shared by reference) by pointer, so per-use lowering of a source-reading input costs O(its operators), and add a source-headed shape to the G9 probe (`klisp-lazyflow/src/lib.rs`, `klisp-lazyflow/tests/`) (after: T9)
- [x] T10 Add `("extend" i [stage ...])` prefix nodes, written where two or more chains continue past a prefix, keyed by structure, decoded with the prefix shared and each node depth-checked; the bridge plans a shared stage prefix once per compile through a per-link plan cache with fused runs held as lists of shared segments, so source-headed prefixes, which cannot be cloned, also lower once (`src/value.rs`, `src/io.rs`, `src/artifact.rs`, `README.md`) (after: T9)
- [x] G10 Run the shared-prefix test and verify linear text and a shared decoded prefix (after: T10)
- [x] G7 Run the at-cap nested merge and zip resume tests and verify both resume from the journal and the `IoCache` snapshot (after: T8)
- [x] G8 Run the shared-input test and verify the encoding is linear in the node count and the decoded input is shared (after: T8)
- [x] T13 Hold fused runs as persistent segment lists so planning a pipe that extends the previous one costs O(1) more, and add chained extensions to the G9 probe (`klisp-lazyflow/src/lib.rs`, `klisp-lazyflow/tests/`) (after: T10)
- [x] T12 Write a pending pipe terminal's pipe once in `IoCache` snapshots and rebuild the pending command's arguments from it on restore, after confirming they are always derivable (`src/io.rs`, `src/artifact.rs`, `README.md`) (after: T10)
- [x] G11 Run the one-copy snapshot test and verify the pipe appears once and resume and replay are unchanged (after: T12)
- [x] G6 Run `cargo test --all-features`, the bridge's tests and strict clippy over all features and targets with warnings denied, and verify they pass (after: T7, T8, T9, T10, T11, T12, T13, G11, G1, G2, G3, G4, G5, G7, G8, G9, G10)
