#!/usr/bin/env bash
# Run the local merge gates in one dev-shell session: fmt check (root +
# klisp-capi + callgraph), early klisp-spec compile check, clippy (all features,
# zero features, and klisp-capi), klisp tests (all features and zero features),
# the call-graph gate and its fixture self-test (scripts/callgraph-gate.sh),
# and klisp-spec tests (default and all features).
#
# Usage: scripts/gates.sh [--fast | --quick]
# --fast runs fmt, spec-check, clippy (root + klisp-capi), and lib unit tests
# skipping the slow 1M-deep debug stress modules for quick inner-loop feedback.
# --quick runs all gates except the two klisp-spec test suites.
# Prints one PASS/FAIL line per gate, writes each gate's full log to
# ./tmp/gates/<gate>.log, and exits non-zero if any gate failed.
# Deps: nix (the repo flake), run from anywhere inside the repo or a worktree.
set -euo pipefail

root="$(git rev-parse --show-toplevel)"
mode="full"
case "${1:-}" in
  "") ;;
  --fast) mode="fast" ;;
  --quick) mode="quick" ;;
  *)
    echo "usage: $0 [--fast | --quick]" >&2
    exit 2
    ;;
esac
log_dir="$root/tmp/gates"
mkdir -p "$log_dir"

exec nix develop "$root" -c bash -s "$root" "$log_dir" "$mode" <<'EOF'
set -uo pipefail
root="$1"
log_dir="$2"
mode="$3"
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

gate fmt bash -c 'cargo fmt --all -- --check && cargo fmt --manifest-path klisp-capi/Cargo.toml -- --check && cargo fmt --manifest-path tools/callgraph/Cargo.toml -- --check && cargo fmt --manifest-path tools/callgraph/fixture/Cargo.toml -- --check'
gate spec-check cargo check --manifest-path klisp-spec/Cargo.toml --all-features
gate clippy-all cargo clippy --all-targets --all-features -- -D warnings
gate clippy-none cargo clippy --all-targets -- -D warnings
gate clippy-capi cargo clippy --manifest-path klisp-capi/Cargo.toml --all-targets -- -D warnings
if [[ "$mode" == "fast" ]]; then
  gate test-fast cargo test --all-features --lib -- --skip value_drop_tests --skip value_eq_tests --skip stored_text_tests
  exit "$failed"
fi
gate test-all cargo test --all-features
gate test-none cargo test
gate callgraph scripts/callgraph-gate.sh
gate callgraph-selftest scripts/callgraph-gate.sh --self-test
if [[ "$mode" == "full" ]]; then
  gate spec-default cargo test --manifest-path klisp-spec/Cargo.toml
  gate spec-all cargo test --manifest-path klisp-spec/Cargo.toml --all-features
fi
exit "$failed"
EOF
