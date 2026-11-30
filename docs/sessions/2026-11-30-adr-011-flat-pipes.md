# Session adr-011-flat-pipes

Plan: ADR-011 (Flat pipe chains and stage fusion)

- [ ] S1 running p1 work required ADR-011 T1 Reshape PipeVal to head plus shared append-only stage chain
  result: worker commit aa336ca on worktree-agent-a516ef36e3bee9a3d (.claude/worktrees/agent-a516ef36e3bee9a3d); all checks pass; also looped pipe_heap_bytes/depth (T2) and bridge lowering (T4) as a side effect; awaiting review S14
- [ ] S2 pending p1 work required ADR-011 T2 Loop pipe_heap_bytes and depth count over stages() (after: S1)
- [ ] S3 pending p1 work required ADR-011 T3 Flat "chain" encoding in journal, snapshot, artifact; decode both forms (after: S2)
- [ ] S4 pending p1 work required ADR-011 T4 Bridge lowers by iterating the stage list (after: S1)
- [ ] S5 pending p1 work required ADR-011 T5 Fuse map/filter/filter_map runs into one lazyflow operator (after: S4)
- [ ] S6 pending p1 work required ADR-011 T6 Depth count follows post-fusion operator chain (after: S2, S5)
- [ ] S7 pending p1 work required ADR-011 T7 Measure overflow point, set MAX_PIPE_DEPTH, record in ADR (after: S6)
- [ ] S8 pending p1 gate required ADR-011 G1 10000-stage map pipe on 2 MiB thread (after: S3, S6)
- [ ] S9 pending p1 gate required ADR-011 G2 Bridge fused_run test (after: S5, S6)
- [ ] S10 pending p1 gate required ADR-011 G3 Cap at most a quarter of measured overflow (after: S7)
- [ ] S11 pending p1 gate required ADR-011 G4 300-stage journal and snapshot resume (after: S3)
- [ ] S12 pending p1 gate required ADR-011 G5 Nested ADR-009 encoding decodes to flat form (after: S3)
- [ ] S13 pending p1 gate required ADR-011 G6 Full suite, bridge tests, strict clippy (after: S7, S8, S9, S10, S11, S12)
- [ ] S14 running p1 review required S1 /adr-review of S1 branch worktree-agent-a516ef36e3bee9a3d
