#!/usr/bin/env bash
# Run the local merge gates in one dev-shell session: fmt check, clippy
# (all features and zero features), klisp tests (all features and zero
# features), the call-graph gate and its fixture self-test
# (scripts/callgraph-gate.sh), and klisp-spec tests (default and all features).
#
# Usage: scripts/gates.sh [--quick]
# --quick skips the two klisp-spec runs. Prints one PASS/FAIL line per gate,
# writes each gate's full log to ./tmp/gates/<gate>.log, and exits non-zero
# if any gate failed.
# Deps: nix (the repo flake), run from anywhere inside the repo or a worktree.
set -euo pipefail

root="$(git rev-parse --show-toplevel)"
quick=0
if [[ "${1:-}" == "--quick" ]]; then
  quick=1
fi
log_dir="$root/tmp/gates"
mkdir -p "$log_dir"

exec nix develop "$root" -c bash -s "$root" "$log_dir" "$quick" <<'EOF'
set -uo pipefail
root="$1"
log_dir="$2"
quick="$3"
cd "$root"
failed=0

gate() {
  local name="$1"
  shift
  if "$@" >"$log_dir/$name.log" 2>&1; then
    echo "PASS $name"
  else
    echo "FAIL $name (log: $log_dir/$name.log)"
    failed=1
  fi
}

gate fmt cargo fmt --all -- --check
gate clippy-all cargo clippy --all-targets --all-features -- -D warnings
gate clippy-none cargo clippy --all-targets -- -D warnings
gate test-all cargo test --all-features
gate test-none cargo test
gate callgraph scripts/callgraph-gate.sh
gate callgraph-selftest scripts/callgraph-gate.sh --self-test
if [[ "$quick" == 0 ]]; then
  gate spec-default cargo test --manifest-path klisp-spec/Cargo.toml
  gate spec-all cargo test --manifest-path klisp-spec/Cargo.toml --all-features
fi
exit "$failed"
EOF
