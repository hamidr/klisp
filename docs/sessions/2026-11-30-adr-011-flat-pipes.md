# Session adr-011-flat-pipes

Plan: ADR-011 (Flat pipe chains and stage fusion)

- [x] S1 done p1 work required ADR-011 T1 Reshape PipeVal to head plus shared append-only stage chain
  result: merged 333707e after S14 /adr-review PASS; PipeVal is head + Arc-linked StageChain, iterative Drop/PartialEq, encoders byte-identical (golden-checked); bridge lowering and pipe_heap_bytes/depth already loop (covers T4, T2)
- [ ] S2 dropped p1 work required ADR-011 T2 Loop pipe_heap_bytes and depth count over stages() (after: S1)
  result: covered by S1 (333707e): pipe_heap_bytes loops over chain links, depth() adds stage_count() in O(1); T2 ticked
- [x] S3 done p1 work required ADR-011 T3 Flat "chain" encoding in journal, snapshot, artifact; decode both forms (after: S2)
  result: merged after S16 /adr-review PASS; journal/snapshot/artifact write one flat chain form per linear run, decoder reads flat and ADR-009 nested without per-stage recursion; at merge: renamed linear G4 test to ..._resumes_from_the_cache, README notes old journals holding a pipe no longer replay
- [ ] S4 dropped p1 work required ADR-011 T4 Bridge lowers by iterating the stage list (after: S1)
  result: covered by S1 (333707e): compile_pipe_with_state lowers the head then loops stages() via lower_stage, one operator per stage; T4 ticked
- [x] S5 done p1 work required ADR-011 T5 Fuse map/filter/filter_map runs into one lazyflow operator (after: S4, S20, S21)
  result: worker commit b746e8c on worktree-agent-aff9d9e780f0dbeb3; all checks pass; plan_ops fuses map/filter/filter_map runs; G2 test fused_run_of_10000_map_and_filter_stages_is_one_operator_on_a_2_mib_thread asserts the plan, but a fused run is try_map + and_then = two lazyflow operators (one needs Pipe::try_filter_map in lazyflow: user decision); S19 FAIL: worktree kept at .claude/worktrees/agent-aff9d9e780f0dbeb3 (attempt 1 of 2)
  result: attempt 2: worker commit c77e7ed (rebased on 5d2b2ea); each fused run lowers to one try_filter_map; G2 test counts emitted lazyflow operators (red 2, green 1); lower_stage total; Consequences gained error-order note; merged after S27 PASS
- [x] S6 done p1 work required ADR-011 T6 Depth count follows post-fusion operator chain (after: S2, S5, S18)
  result: worker commit 23a70fa on worktree-agent-ab0da581e3f0b607b; all checks pass; PipeStage::is_fusable shared with bridge FusedStep::of; StageLink stores post-fusion operator count; 10,000-map script chain accepted at depth 2; merged after S28 PASS
- [x] S7 done p1 work required ADR-011 T7 Measure overflow point, set MAX_PIPE_DEPTH, record in ADR (after: S6, S30, S31)
  result: worker commit 35c768c on worktree-agent-a7ad9790439cf67f3; worst case nested zip/merge overflows at 707 (bridge lowering recursion, compile_pipe_head), linear worst flat_map 917; MAX_PIPE_DEPTH 256 -> 176; all checks pass; merged after S36 PASS; at merge: [ADR-011 T7] subject, depth wording (706 combinators over once) and probed-heads scope fixed, platform and lazyflow version recorded
- [x] S8 done p1 gate required ADR-011 G1 10000-stage map pipe on 2 MiB thread (after: S3, S6, S32)
  result: cargo test --features pipe given_a_10000_stage_map_pipe: 1 passed
- [x] S9 done p1 gate required ADR-011 G2 Bridge fused_run test (after: S5, S6)
  result: cargo test --manifest-path klisp-lazyflow/Cargo.toml fused_run: 4 passed, incl. fused_run_of_10000_map_and_filter_stages_is_one_operator_on_a_2_mib_thread
- [x] S10 done p1 gate required ADR-011 G3 Cap at most a quarter of measured overflow (after: S7)
  result: PASS in main: overflow at 707 unfused operators (kind zip over once); 176 * 4 = 704 <= 707; recorded in ADR-011
- [x] S11 done p1 gate required ADR-011 G4 300-stage journal and snapshot resume (after: S3, S17)
  result: cargo test --features pipe given_a_300_stage_pipe_when_snapshotted: 2 passed (linear 300-stage and zip of two 150-stage runs)
- [x] S12 done p1 gate required ADR-011 G5 Nested ADR-009 encoding decodes to flat form (after: S3)
  result: cargo test --features pipe given_adr009_nested_encoding_when_decoded_then_flat: 1 passed
- [ ] S13 pending p1 gate required ADR-011 G6 Full suite, bridge tests, strict clippy (after: S7, S8, S9, S10, S11, S12, S39, S40, S41, S43, S44, S48, S49)
  result: reopened by the ADR-011 T8 amendment; earlier PASS in main at 9b2ccd5: root 174+22+3+15+4 passed, bridge 10 + pipe_depth_cap 1 passed (2 ignored), clippy -D warnings clean for root and bridge
- [x] S14 done p1 review required S1 /adr-review of S1 branch worktree-agent-a516ef36e3bee9a3d
  result: PASS; non-blocking: stale comment io_tests.rs:1823 (fixed at merge), stages() allocates a Vec per call (src/value.rs:249), StageArg design proposal (see S15)
- [x] S15 done p2 adr-request optional S14 StageArg abstraction for stage encode/decode
  result: brainstormed; written as ADR-012 (proposed): PipeStage::args() and PipeStage::decode with a typed reader, journal enumerate drops nil, all-variant round-trip test; next /adr-sound 012
  brief: stage args are matched in parallel in encode_journal_stage_args (src/io.rs:~1422), write_pipe_stage_args (src/artifact.rs:~748), decode_pipe_stage (src/artifact.rs:~2198); head tags are string literals in both encoders and the decoder. Proposal: enum StageArg<'a> {Func, Value, Int} in src/value.rs with PipeStage::args() and PipeStage::from_tag_args(tag, args), same for PipeHead; each codec maps StageArg to its format. Current shape forces lockstep edits for any new stage or the T3 chain form.
- [x] S16 done p1 review required S3 /adr-review of S3 branch worktree-agent-a9023425ff708285c
  result: PASS, corrected to FAIL after merge: decode of snapshot/artifact skips MAX_PIPE_DEPTH (only builtins.rs:8 checks; flat form lifts the nesting cap that bounded it), so a stored long pipe reaches the host via io.rs:839 (spawned blocker S18); low: linear 300-stage G4 case is a codec round trip, not a VM resume (spawned S17); info: G5 covers only take stages; StageArg proposal repeated (S15)
- [x] S17 done p1 work required S16 Rebuild the linear 300-stage G4 test as an in-VM build, suspend and resume from journal and cache once the cap counts post-fusion (after: S6, S18)
  result: merged 28f5540 (test only; reviewed inline by main); 300-stage linear map/filter pipe split by take/drop, built in script, resumed from cache and full journal replay; red on 41d9bd1, green on main
- [x] S18 done p0 work blocker S16 Enforce MAX_PIPE_DEPTH when decoding a pipe value or terminal from a snapshot or artifact, one shared check with the stage builtins; trim the linear 300-stage test under the cap until S17
  result: merged after S22 /adr-review PASS; PipeVal::check_depth shared by pipe_stage and decode_top_pipe_val at every top-level decode site (only cache_from_text decodes pipes); linear G4 test cut to 255 stages until S17; TODO reworded to name ADR-011 T6/G4
- [x] S19 done p1 review required S5 /adr-review of S5 branch worktree-agent-aff9d9e780f0dbeb3
  result: FAIL; a fused run is try_map + and_then (lib.rs:654-666) = two lazyflow operators, but T5, Decision 4/5 and G2 say one; G2 test asserts the plan, not the lowered chain; error order within a chunk changed (record in Consequences); fusion logic, fuel accounting, checks all pass
- [x] S20 done p0 adr-request blocker S19 Fused run is two lazyflow operators: add Pipe::try_filter_map to lazyflow, or amend ADR-011 to count a fused run as two
  brief: lazyflow has try_map (cannot drop) and and_then (cannot fail), from_factory is pub(crate); a PullTryFilterMap next to PullAndThen in /Users/hamid/Src/lazyflow/src/pull.rs makes each fused run and take_while one pull level. Alternative: amend Decisions 4-5, T5, T6, G2 to two operators; T7 must then measure with a two-operator stage to keep the 4:1 margin.
  result: user chose adding Pipe::try_filter_map to lazyflow (spawned S21); ADR-011 stays as written
- [x] S21 done p0 work blocker S20 Add Pipe::try_filter_map (PullTryFilterMap) to lazyflow with tests, CHANGELOG and a 0.14.2 version bump, no publish (repo /Users/hamid/Src/lazyflow)
  result: lazyflow commit c98fdf0 on branch s21-try-filter-map (/Users/hamid/Src/lazyflow/.claude/worktrees/s21-try-filter-map); PullTryFilterMap one pull level, loop over pull_next; 8 tests incl. 100k drops on 256 KiB thread (mutation-checked); gate.sh ok; merged into lazyflow main (ff) after S23 PASS; user pushed and published lazyflow 0.14.2 to crates.io
- [x] S22 done p0 review required S18 /adr-review of S18 branch worktree-agent-a51ad680ac6c028a9
  result: PASS; low: G4 filter matches a 255-stage linear test, so G4 needs S17 first (already after: S17); info: fold/collect/first/for_each terminal decode arms untested individually
- [x] S23 done p0 review required S21 Review lazyflow branch s21-try-filter-map
  result: PASS; consistent with try_map (chunk-local discard of Ok outputs before an Err, inherited); spawned optional S24, S25
- [x] S24 done p3 work optional S23 lazyflow README operator table: add try_map / try_filter_map row and a test pinning chunk-local discard on Err
  result: done in main without a worker (docs and characterization tests); lazyflow 34580dd: README rows, doc notes, CHANGELOG Unreleased, two chunk-discard tests; scripts/gate.sh: tests 452 passed, 0 failed; gate: ok; not released
- [ ] S25 dropped p3 work optional S23 lazyflow: lower and_then through PullTryFilterMap and delete PullAndThen
  result: dropped by the user: two similar operators, not three; PullAndThen's buf saves nothing on emitting chunks, so the merge only removes ~25 lines
- [x] S26 done p1 work required user Pin the bridge to lazyflow 0.14.2: lazyflow = { version = "0.14.2", path = "../../lazyflow" } in klisp-lazyflow/Cargo.toml, update Cargo.lock (after: S5)
  result: done in main (one-line config change, no worker); bridge tests 9 passed, clippy -D warnings clean
- [x] S27 done p1 review required S5 /adr-review of S5 attempt 2, branch worktree-agent-aff9d9e780f0dbeb3 at c77e7ed
  result: PASS; low: G2 counter counts lower_fused_run wrappers, not lazyflow operators (lazyflow cannot expose its chain); fusable arm of lower_stage untested; error path charges less total fuel than per-stage lowering
- [x] S28 done p1 review required S6 /adr-review of S6 branch worktree-agent-ab0da581e3f0b607b at 23a70fa
  result: PASS; spawned S29 (nested flat_map aborts at ~800 levels on 2 MiB, uncounted), S30 (is_fusable/FusedStep drift), S31 (check_depth quadratic, uncharged), S32 (G1 test does not exist); S17 also fixes the stale TODO at io_tests.rs:2037; S7 must measure with the worst-case (two-operator) stage
- [x] S30 done p1 work required S28 Make the fusable set one definition: PipeStage::fusable() -> Option<FusableStage> matched exhaustively by the bridge's FusedStep and lower_stage, is_fusable() = fusable().is_some() (after: S6)
  result: worker commit 5844813 on worktree-agent-ae97ff97ced8da370; all checks pass; FusableStage + exhaustive PipeStage::fusable, bridge From<FusableStage> for FusedStep with no wildcard, lower_stage builds one-step runs per variant; merged after S33 PASS; README cap paragraph rewrapped and the misplaced journal clause moved at merge
- [x] S31 done p1 work required S28 Cache the head depth on PipeVal so depth() is O(1) and appends stop walking the merge/zip graph (after: S30)
  result: worker commit 2316ccb on worktree-agent-a76e3ba001ae8b900; head_depth cached in PipeVal::new, depth() = head_depth + chain.operators(); K=n=4000 guard 15.4 s red -> 0.01 s green; memo walk removed; merged after S35 PASS
- [x] S29 done p1 adr-request required S28 Run-time nesting limits: bound flat_map nesting that closures build while a pipe runs, so it cannot abort the host
  result: waiting on the user: needs /brainstorm and a new ADR; user chose a separate ADR plus documenting the limit now (ADR-011 Consequences, README); S7 no longer waits on it
  result: brainstormed; written as ADR-013 (proposed): base depth carried through lowering, flat_map inner pipes charged base + outer depth against MAX_PIPE_DEPTH, stream error past it; next /adr-sound 013
- [x] S32 done p1 work required S28 Add the G1 test given_a_10000_stage_map_pipe_*: build, step, encode, decode and drop a 10,000-stage pipe/map chain on a 2 MiB thread (after: S6)
  result: merged 2669984 (test only; reviewed inline by main, no review subagent); red on 41d9bd1 (cap refused 10,000 stages), green on main
- [x] S33 done p1 review required S30 Review S30 branch worktree-agent-ae97ff97ced8da370 at 5844813
  result: PASS; both drift directions proven in scratch (new variant -> E0004 in bridge; removed variant -> counts still agree); low: guard only fires when the bridge builds, flake has no checks; run grouping rule still written twice (spawned optional S34)
- [ ] S34 pending p3 work optional S33 Bridge proptest (add proptest as a klisp-lazyflow dev-dependency): over random sequences of all 16 stage kinds on a linear head, depth() == 1 + plan_ops().len(), so klisp's and the bridge's run grouping cannot drift
- [x] S35 done p1 review required S31 Review S31 branch worktree-agent-a76e3ba001ae8b900 at 2316ccb
  result: PASS; every PipeVal is built via new/append so head_depth always matches; no overflow possible; timing guard 0.01 s vs 2 s bound, 16.6 s on parent; minor: compare head_depth before head in PartialEq
- [x] S36 done p1 review required S7 Review S7 branch worktree-agent-a7ad9790439cf67f3 at 35c768c
  result: PASS; reran measurement (707 zip over once, merge 707, flat_map 917, take 2510); lldb confirms zip/merge overflow in compile_pipe_head; mixed shapes and deep stage recursion stay above 707; low: subject prefix, depth wording, probed-heads overstatement (fixed at merge); low: only the ignored test checks the quarter margin; info: probe counts a zero-test child as a run; follow-ups: exhaustive probe list, nested merge snapshots may hit the decode nesting limit (S37, S38)
- [ ] S37 dropped p2 work optional S36 Bridge depth-cap probes: derive the probe list from exhaustive matches over PipeStage and PipeHead (add iterate, unfold, empty), require "1 passed" from each child, and add an always-on check that MAX_PIPE_DEPTH * 4 <= the recorded overflow figure
  result: dropped by the user; the cap rests on the single debug aarch64-darwin measurement
- [x] S38 done p1 debug required S36 Reproduce: a snapshot of a pipe with about 50-100 nested merge/zip combinators (under MAX_PIPE_DEPTH) may fail to decode on the SourceLimits nesting limit of 100 (src/syntax.rs:11; src/artifact.rs:735-745)
  result: reproduced on worktree-agent-a12e855d7228aa6af at 866214b (two ignored failing tests): 48 nested merges (depth 49) or 48 fst-projected zips (depth 97) fail IoCache::from_text and Journal::from_text with TooDeep; cause: check_text_limits pre-scan at DEFAULT_MAX_NESTING 100 vs tree-shaped pipe encoding (merge 2, zip 1, chain 1 per level); user chose the flat pipe node table: ADR-011 amended (Decision 3, T8, G7, G8, G6 reopened); fix is S39
- [x] S39 done p1 work required ADR-011 T8 Node-table pipe encoding ("pipes" [node ...] root) in journals, snapshots and artifacts; iterative writers dedup shared inputs; bottom-up decode with index checks and check_depth; builds on S38's failing tests at 866214b (after: S38)
  result: worker commits 1ff5e94 (S38 tests) and 5ea1f4c on worktree-agent-a37465a449399adb9; PipeVal::node_table() iterative post-order walk dedups by pointer; table decoder checks indices and every node's depth; G7 (176-deep merge and zip) and G8 red -> green; lib 182 passed, clippy clean; awaiting review S42
  result: S42 FAIL: attempt 1 of 2; worktree kept; attempt 2: structural dedup, replay-after-restore regression test, per-node depth test, README rewrap
  result: attempt 2: worker commit c317046; node_table keys nodes by artifact form with input indices (pointer map only a fast path); replay-after-restore and equal-separate-Arcs tests red -> green; per-node depth check pinned by a 5,000-merge test (aborts without it); lib 185 passed, clippy clean; merged after S45 PASS as one squashed [ADR-011 T8] commit
- [x] S40 done p1 gate required ADR-011 G7 At-cap nested merge and zip pipes resume from journal and snapshot (after: S39)
  result: PASS in main: given_a_pipe_of_nested_ 2 passed (merge and zip at MAX_PIPE_DEPTH)
- [x] S41 done p1 gate required ADR-011 G8 Shared-input pipe encodes linear in node count and decodes shared (after: S39)
  result: PASS in main: given_a_merge_of_one_shared_input_nested_40_deep 1 passed
- [x] S42 done p1 review required S39 Review S39 branch worktree-agent-a37465a449399adb9 at 5ea1f4c
  result: FAIL: node_table dedups by Arc identity, so values restored from a snapshot rebuild a pipe with different sharing and replay diverges (command `pipe/count` arguments diverged from journal; main returns Done(Int(16))); medium: exponential walks over shared pipes (pipe_heap_bytes, derived PartialEq/Debug, bridge lowering) now reachable from a 3 KB table; low: no test pins the per-node depth check; info: README:330 wrap, T8 box
- [ ] S43 running p1 work required ADR-011 T9 Expanded operator count and heap bytes cached on PipeVal, MAX_PIPE_OPERATORS refused at builtins and decode, O(1) heap_bytes and equality, measured cap; also cache each rendered chain by StageChain link so encoding work follows output size, and check the cap bounds encoding of long fused runs fanned out into many allocations (S45) (after: S39)
  result: stopped before code on worktree-agent-a467585a488a330ec (uncommitted timing probe klisp-lazyflow/tests/pipe_operator_cap.rs): G8's 40-deep self-merge decode conflicts with any operator cap; post-fusion counting leaves 1,000 shared 10,000-stage map pipes (2,001 operators) lowering in 383 ms; user chose: memoize lowering per distinct input (clone the lazyflow Pipe) and keep one post-fusion operator cap measured on run start; split G8 (linear text to 40 levels, shared decode at 8, G9 refuses 40)
  result: worker commits f0256c7, 7b639ab, 605172b on worktree-agent-a467585a488a330ec; memoized lowering (fan-out 368 ms -> 1.02 ms), cached expanded operators and heap bytes, check_limits, worklist equality, bounded Debug, per-link chain ids (prefix fan-out encode 9.6 s -> 0.12 s); MAX_PIPE_OPERATORS 16,384 (self-merge at cap ~31 ms debug); lib 192 passed, clippy clean; note: a pipe source factory is now called once per compile, not per use; awaiting review S50
  result: S50 FAIL: attempt 1 of 2; worktree kept; attempt 2: no memo for subtrees containing a Source head (cached flag), single-use source under merge/zip test, G9 probe with timer stages on a reused runtime and CPU-scoped claim, full heap-bytes reference, looser instant bounds
  result: attempt 2: commits 9e1a9cf, ec3d08f, 05a7425 (rebased attempt 1), 168c6a5 (reads_host_source flag, per-use lowering; single-use source test red left 1 right 2 -> green), 346ea27 (100 ms bounded instant checks), 4a62ecf (G9 on reused runtime with timer stages, paused clock; cap 16,384 holds, worst start 33.4 ms; merge teardown cost recorded); all checks green; awaiting review S51
- [ ] S44 pending p1 gate required ADR-011 G9 Operator cap lowers in under 100 ms; self-merge refused at builtin and decode (after: S43)
- [x] S45 done p1 review required S39 Review S39 attempt 2 at c317046 on worktree-agent-a37465a449399adb9
  result: PASS; replay after restore green for 5 cases (4 red on 5ea1f4c); encoding deterministic across sharing and build order; every feature combination builds; io already depended on artifact; low: re-rendering chains per allocation (1,000 equal 10,001-stage pipes 1.9 s, main 4.1 s), journal renders artifact text only as a key (1.4-3x main), forms stored twice; follow-ups S46, and chain-render caching folded into S43
- [ ] S46 pending p3 work optional S45 Commit the closure-capture and pipes-in-a-list replay-after-restore cases as tests (red on 5ea1f4c, green on c317046)
- [ ] S47 deferred p3 work optional user Lower merge/zip in the bridge with an explicit stack instead of recursion (compile_pipe_head), then re-run the G3 measurement and raise MAX_PIPE_DEPTH to a quarter of the new minimum (about 229 if flat_map at 917 becomes the limit); run after ADR-013 lands, since both touch compile_nested
- [ ] S48 pending p1 work required ADR-011 T10 Prefix nodes ("extend" i [stage ...]) written where two or more chains continue past a prefix, keyed by structure, decoded shared (after: S43)
- [ ] S49 pending p1 gate required ADR-011 G10 1,000 pipes extending one 10,000-stage prefix encode linear and decode shared (after: S48)
- [x] S50 done p1 review required S43 Review S43 branch worktree-agent-a467585a488a330ec at 605172b
  result: FAIL: high: memoized lowering calls a host source factory once and clones its pipe; single-use sources (from_pull_once, lazyflow-io file/net) fail on the second use (main Ok([1,2,1,2]), branch Err already consumed); medium: lowering is O(distinct stages) only for Arc-shared inputs (1,000 one-stage extensions of a 10,000-stage prefix lower in 343 ms); medium: G9 optimistic (fresh runtime per run, no timer stages); low: heap-bytes reference misses Iterate/Unfold/Source/Scan/ChunksTimeout; low: 10 ms INSTANT asserts tight
- [ ] S51 running p1 review required S43 Review S43 attempt 2 at 4a62ecf on worktree-agent-a467585a488a330ec
