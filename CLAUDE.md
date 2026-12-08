## Project Tools

| Tool | Purpose | Usage |
| --- | --- | --- |
| `scripts/spec-probe.sh` | Run an ad-hoc directory of `*.spec.klisp` files through the klisp-spec harness, log to `./tmp/spec-probe/` | `scripts/spec-probe.sh <spec-dir> [--pipe] [-- <libtest args>]` |
| `scripts/callgraph-gate.sh` | Call-graph gate (ADR-032): print cycle class counts (`drop-glue`, `std-log`, `to-remove`) with each proven class's deep test, and fail on unclassified cycles, new members joining a classified cycle, new indirect-call sites (with counts), new address-taken or public-trait `dyn-impl` functions not in `scripts/callgraph-baseline.txt` / `scripts/callgraph-indirect.txt` / `scripts/callgraph-address-taken.txt`, or stale entries; `--update` preserves existing classes and marks new cycles `UNCLASSIFIED`; logs to `./tmp/callgraph/` | `scripts/callgraph-gate.sh [--update \| --self-test]` |
| `scripts/fmt.sh` | Format (or `--check`) all Rust workspaces (root, `klisp-capi`, `tools/callgraph`, `tools/callgraph/fixture`) in one dev shell | `scripts/fmt.sh [--check]` |
| `scripts/gates.sh` | Run fmt (all workspaces), early `klisp-spec` check, clippy (all, zero, `klisp-capi`), tests (all and zero features), the call-graph gate and its self-test, plus `klisp-spec` in one dev shell, one PASS/FAIL line per gate, logs to `./tmp/gates/` | `scripts/gates.sh [--fast \| --quick]` |
| `scripts/each-test.sh` | Run each matching lib unit test in its own process so a stack-overflow abort marks one test red; one exit line per test | `scripts/each-test.sh <test-path-prefix> [--filter SUBSTR] [-- <cargo test args>]` |
