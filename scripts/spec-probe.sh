#!/usr/bin/env bash
# Run one ad-hoc directory of *.spec.klisp files through the klisp-spec harness.
#
# Usage: scripts/spec-probe.sh <spec-dir> [--pipe] [-- <libtest args>]
# Prints the test lines and failure blocks, writes the full log to
# ./tmp/spec-probe/<dir-name>.log, and exits with cargo's status.
# Deps: nix (the repo flake), run from anywhere inside the repo or a worktree.
set -euo pipefail

dir="${1:?usage: scripts/spec-probe.sh <spec-dir> [--pipe] [-- <libtest args>]}"
shift
features=()
if [[ "${1:-}" == "--pipe" ]]; then
  features=(--features pipe)
  shift
fi
if [[ "${1:-}" == "--" ]]; then
  shift
fi

root="$(git rev-parse --show-toplevel)"
abs="$(cd "$dir" && pwd)"
log_dir="$root/tmp/spec-probe"
mkdir -p "$log_dir"
log="$log_dir/$(basename "$abs").log"

set +e
KLISP_SPEC_DIR="$abs" nix develop "$root" -c cargo test \
  --manifest-path "$root/klisp-spec/Cargo.toml" "${features[@]}" \
  --test specs -- "$@" >"$log" 2>&1
status=$?
set -e

sed -n '/^running /,$p' "$log" | grep -v '^error: test failed' || true
echo "log: $log"
exit "$status"
