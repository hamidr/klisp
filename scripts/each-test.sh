#!/usr/bin/env bash
# Run each matching unit test of the klisp lib in its own process, so a stack
# overflow abort in one test marks that test red instead of killing the whole
# test binary. Prints one line per test: its exit status, its name, and the
# first overflow, panic or result line it printed; exits 1 if any test failed.
#
# Usage: scripts/each-test.sh <test-path-prefix> [--filter SUBSTR] [-- <cargo test args>]
#   e.g. scripts/each-test.sh value_drop_tests --filter map -- --all-features --release
# Deps: cargo (run inside `nix develop`, or the script re-enters it), jq.
set -uo pipefail

if [[ -z "${IN_NIX_SHELL:-}" ]]; then
  exec nix develop -c "$0" "$@"
fi

if [[ $# -lt 1 ]]; then
  echo "usage: $0 <test-path-prefix> [--filter SUBSTR] [-- <cargo test args>]" >&2
  exit 2
fi
prefix="$1"
shift
filter=""
if [[ "${1:-}" == "--filter" ]]; then
  filter="${2:?--filter needs a value}"
  shift 2
fi
if [[ "${1:-}" == "--" ]]; then
  shift
fi

root="$(git rev-parse --show-toplevel)"
mkdir -p "$root/tmp"
err_log="$root/tmp/each-test-build.err"
bin=$(cargo test "$@" --lib --no-run --message-format=json 2>"$err_log" |
  jq -r 'select(.profile.test == true and .target.kind == ["lib"]) | .executable' | tail -1)
if [[ -z "$bin" || ! -x "$bin" ]]; then
  cat "$err_log" >&2
  echo "could not build the lib test binary" >&2
  exit 2
fi

failed=0
count=0
while IFS= read -r name; do
  [[ -n "$filter" && "$name" != *"$filter"* ]] && continue
  count=$((count + 1))
  out=$("$bin" --exact "$name" --test-threads 1 2>&1)
  rc=$?
  [[ $rc -ne 0 ]] && failed=$((failed + 1))
  last=$(printf '%s\n' "$out" | grep -E 'overflowed|panicked|test result' | head -1)
  echo "exit=$rc $name :: $last"
done < <("$bin" --list 2>/dev/null | sed -n "s/^\(${prefix}[^ ]*\): test$/\1/p")

echo "ran $count, failed $failed"
[[ $failed -eq 0 ]]
