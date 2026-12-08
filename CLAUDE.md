## Project Tools

| Tool | Purpose | Usage |
| --- | --- | --- |
| `scripts/spec-probe.sh` | Run an ad-hoc directory of `*.spec.klisp` files through the klisp-spec harness, log to `./tmp/spec-probe/` | `scripts/spec-probe.sh <spec-dir> [--pipe] [-- <libtest args>]` |
| `scripts/callgraph-gate.sh` | Call-graph ratchet (ADR-032): fail on cycles (direct calls plus edges to every function whose address a function hands out), indirect-call sites (with counts) or address-taken functions in the klisp and klisp-capi LLVM IR not in `scripts/callgraph-baseline.txt` / `scripts/callgraph-indirect.txt` / `scripts/callgraph-address-taken.txt`, or on stale entries; logs to `./tmp/callgraph/` | `scripts/callgraph-gate.sh [--update \| --self-test]` |
| `scripts/gates.sh` | Run fmt, clippy and tests (all and zero features), the call-graph gate and its self-test, plus klisp-spec in one dev shell, one PASS/FAIL line per gate, logs to `./tmp/gates/` | `scripts/gates.sh [--quick]` |
| `scripts/each-test.sh` | Run each matching lib unit test in its own process so a stack-overflow abort marks one test red; one exit line per test | `scripts/each-test.sh <test-path-prefix> [--filter SUBSTR] [-- <cargo test args>]` |
