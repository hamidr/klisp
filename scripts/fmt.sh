#!/usr/bin/env bash
# Format (or check formatting of) all Rust workspaces in the repo in one
# dev-shell session: root workspace, klisp-capi, tools/callgraph, and
# tools/callgraph/fixture.
#
# Usage: scripts/fmt.sh [--check]
# Deps: nix (the repo flake), run from anywhere inside the repo or a worktree.
set -euo pipefail

root="$(git rev-parse --show-toplevel)"
check=0
if [[ "${1:-}" == "--check" ]]; then
  check=1
elif [[ $# -gt 0 ]]; then
  echo "usage: $0 [--check]" >&2
  exit 2
fi

exec nix develop "$root" -c bash -s "$root" "$check" <<'EOF'
set -euo pipefail
root="$1"
check="$2"
cd "$root"

extra=()
if [[ "$check" == 1 ]]; then
  extra=(-- --check)
fi

cargo fmt --all "${extra[@]}"
cargo fmt --manifest-path klisp-capi/Cargo.toml "${extra[@]}"
cargo fmt --manifest-path tools/callgraph/Cargo.toml "${extra[@]}"
cargo fmt --manifest-path tools/callgraph/fixture/Cargo.toml "${extra[@]}"
EOF
