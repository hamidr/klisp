# Session adr-014-remove-pipe-depth-cap

Plan: ADR-014 (Remove MAX_PIPE_DEPTH via trampoline lazyflow and iterative bridge)

- [x] S1 done p1 work required ADR-014 T1 Pin lazyflow 0.14.4; add iterative Drop for PipeVal (and Value::Pipe in detach_owned_children); make Lowering::pipe/head iterative; isolate nested StepResult::Pipe terminals in eval_io_func via tokio::spawn
  result: attempt 1: worker commit 0f33479 on adr-014-t1 (/Users/hamid/Src/klisp/tmp/wt-adr-014-t1); S9 FAIL (spawned nested terminal leaks on outer future drop; PipeVal::drop can share detach_pipe_val_children); retrying attempt 2 on same worktree
  result: attempt 2: merged 70b3114 after S10 PASS; JoinSet abort-on-drop + unified PipeVal::drop sharing detach_pipe_val_children; full feature matrix + bridge + clippy + fmt green
- [x] S2 done p1 work required ADR-014 T2 Remove MAX_PIPE_DEPTH, PipeVal depth-cap enforcement, and bridge inner_base/charge_nesting; replace MAX_PIPE_OPERATORS with DEFAULT_MAX_PIPE_OPERATORS = 16_384 and configurable max_pipe_operators on Limits, SourceLimits, and PipeLimits (after: S1)
  result: merged 4a57396 after S11 PASS; zero MAX_PIPE_DEPTH remaining; configurable max_pipe_operators on Limits/SourceLimits/PipeLimits tested stricter and looser; 4 obsolete depth-cap test files deleted (-939 net lines); full feature matrix + bridge + clippy + fmt green
- [x] S3 done p1 work required ADR-014 T3 Replace pipe_depth_cap.rs, flat_map_nesting_cap.rs, io_closure_nesting_cap.rs, and tests/common/mod.rs with portable 256 KiB stack-safety tests (G1 1,000-deep merge/zip + snapshot round-trip, G2 500+ nested flat_map/eval_map/for_each + fuel-bounded infinite recursion); update README.md and ADR-011 notes (after: S2)
  result: merged 7c9d07c after S12 PASS; pipe_stack_safety.rs 3/3 pass on 256 KiB debug threads; fixed max_total_fuel vs pipe cancelled error precedence; README + ADR-011 updated
- [x] S4 done p1 gate required ADR-014 G1 cargo test --manifest-path klisp-lazyflow/Cargo.toml deep_merge_and_zip_1000_on_256k_stack passes on 256 KiB debug thread (after: S3)
  result: PASS in main at 7c9d07c: test deep_merge_and_zip_1000_on_256k_stack ... ok (1 passed, 1.99s)
- [x] S5 done p1 gate required ADR-014 G2 cargo test --manifest-path klisp-lazyflow/Cargo.toml deep_runtime_nesting_on_256k_stack passes on 256 KiB debug thread (after: S3)
  result: PASS in main at 7c9d07c: test deep_runtime_nesting_on_256k_stack ... ok (1 passed, 0.10s)
- [x] S6 done p1 gate required ADR-014 G3 rg MAX_PIPE_DEPTH src/ klisp-lazyflow/ returns zero matches and custom max_pipe_operators tests pass on Limits, SourceLimits, and PipeLimits (after: S2, S3)
  result: PASS in main at 7c9d07c: MAX_PIPE_DEPTH matches: 0; stricter and looser max_pipe_operators tests pass on Limits, SourceLimits, and PipeLimits (incl. dynamic flat_map inner pipe)
- [x] S7 done p1 gate required ADR-014 G4 Full suites (--all-features, --no-default-features, --features io, --features pipe, bridge) and strict clippy -D warnings (root and bridge) pass (after: S1, S2, S3, S4, S5, S6)
  result: PASS in main at 7c9d07c: fmt clean (root, bridge); clippy -D warnings clean (root, bridge); root --all-features, --no-default-features, --features io, --features pipe all pass (incl. 4 doc-tests); bridge 18 unit + 1 memory + 9 operator_cap (1 ignored) + 3 stack_safety pass
- [ ] S8 waiting p2 status required ADR-014 Report gate results and ask whether to set ADR-014 implemented and mark ADR-013 superseded (after: S4, S5, S6, S7)
- [x] S9 done p1 review required S1 Review S1 branch adr-014-t1 at 0f33479
  result: FAIL; high: bare tokio::spawn in eval_io_func detaches/leaks nested terminal on outer future drop (use JoinSet or AbortOnDrop); medium: PipeVal::drop only detaches Merge/Zip and can share detach_pipe_val_children
- [x] S10 done p1 review required S1 Review S1 attempt 2 branch adr-014-t1 at 26179f2
  result: PASS; JoinSet abort-on-drop and unified PipeVal::drop verified; all checks clean
- [x] S11 done p1 review required S2 Review S2 branch adr-014-t2 at 2ea641d
  result: PASS; zero blocking findings; all decode/eval/bridge paths verified enforcing max_pipe_operators
- [x] S12 done p1 review required S3 Review S3 branch adr-014-t3 at 23fc852
  result: PASS; zero findings; 256 KiB stack tests, error precedence fix, README/ADR-011 docs, and docmeta all verified
