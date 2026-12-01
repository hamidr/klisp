# Session adr-014-remove-pipe-depth-cap

Plan: ADR-014 (Remove MAX_PIPE_DEPTH via trampoline lazyflow and iterative bridge)

- [ ] S1 running p1 work required ADR-014 T1 Pin lazyflow 0.14.4; add iterative Drop for PipeVal (and Value::Pipe in detach_owned_children); make Lowering::pipe/head iterative; isolate nested StepResult::Pipe terminals in eval_io_func via tokio::spawn
  result: worker commit 0f33479 on adr-014-t1 (/Users/hamid/Src/klisp/tmp/wt-adr-014-t1); all 3 for_each tests red SIGABRT -> green (8/8), 2,000-deep PipeVal/closure drop + 1,000-deep Merge/Zip lower on 256 KiB red -> green; full feature matrix + clippy + fmt green; awaiting review S9
- [ ] S2 pending p1 work required ADR-014 T2 Remove MAX_PIPE_DEPTH, PipeVal depth-cap enforcement, and bridge inner_base/charge_nesting; replace MAX_PIPE_OPERATORS with DEFAULT_MAX_PIPE_OPERATORS = 16_384 and configurable max_pipe_operators on Limits, SourceLimits, and PipeLimits (after: S1)
- [ ] S3 pending p1 work required ADR-014 T3 Replace pipe_depth_cap.rs, flat_map_nesting_cap.rs, io_closure_nesting_cap.rs, and tests/common/mod.rs with portable 256 KiB stack-safety tests (G1 1,000-deep merge/zip + snapshot round-trip, G2 500+ nested flat_map/eval_map/for_each + fuel-bounded infinite recursion); update README.md and ADR-011 notes (after: S2)
- [ ] S4 pending p1 gate required ADR-014 G1 cargo test --manifest-path klisp-lazyflow/Cargo.toml deep_merge_and_zip_1000_on_256k_stack passes on 256 KiB debug thread (after: S3)
- [ ] S5 pending p1 gate required ADR-014 G2 cargo test --manifest-path klisp-lazyflow/Cargo.toml deep_runtime_nesting_on_256k_stack passes on 256 KiB debug thread (after: S3)
- [ ] S6 pending p1 gate required ADR-014 G3 rg MAX_PIPE_DEPTH src/ klisp-lazyflow/ returns zero matches and custom max_pipe_operators tests pass on Limits, SourceLimits, and PipeLimits (after: S2, S3)
- [ ] S7 pending p1 gate required ADR-014 G4 Full suites (--all-features, --no-default-features, --features io, --features pipe, bridge) and strict clippy -D warnings (root and bridge) pass (after: S1, S2, S3, S4, S5, S6)
- [ ] S8 pending p2 status required ADR-014 Report gate results and ask whether to set ADR-014 implemented and mark ADR-013 superseded (after: S4, S5, S6, S7)
- [ ] S9 running p1 review required S1 Review S1 branch adr-014-t1 at 0f33479
