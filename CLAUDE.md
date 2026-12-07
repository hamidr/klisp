## Project Tools

| Tool | Purpose | Usage |
| --- | --- | --- |
| `scripts/spec-probe.sh` | Run an ad-hoc directory of `*.spec.klisp` files through the klisp-spec harness, log to `./tmp/spec-probe/` | `scripts/spec-probe.sh <spec-dir> [--pipe] [-- <libtest args>]` |
| `scripts/gates.sh` | Run fmt, clippy and tests (all and zero features) plus klisp-spec in one dev shell, one PASS/FAIL line per gate, logs to `./tmp/gates/` | `scripts/gates.sh [--quick]` |
