#!/usr/bin/env bash
# Call-graph gate (ADR-032 Decision 6, measurement G1), ratchet mode. Builds
# the call graph of klisp and klisp-capi from LLVM IR and compares three lists
# with committed baselines; it fails on an entry a baseline lacks and on a
# baseline entry that no longer exists, so the baselines shrink with the code.
#
# The graph's edges, between functions merged by demangled name:
#   - direct calls (call, invoke, callbr);
#   - a call of rustc's __rust_try(try_fn, data, catch_fn) (catch_unwind)
#     counts as direct calls of try_fn and catch_fn;
#   - reference edges: a function that writes another function's address
#     (call argument, store, or a global it references whose initializer
#     holds it, transitively: a vtable, a static) gets an edge to it, since
#     upstream code may call it. So recursion through an indirect call inside
#     std or another crate (derived Debug via &dyn Debug, Display via
#     debug_tuple, Once, OnceLock, LazyLock, catch_unwind and scoped-thread
#     closures, Box<dyn Fn> or Box<dyn Iterator> callbacks) is a cycle, also
#     when an existing callback's body changes.
# What it lists, for names that mention klisp or klisp_capi (an item of the
# crate, or a generic instantiated with its types, as drop/clone/eq glue):
#   scripts/callgraph-baseline.txt       cycles of those edges: strongly
#     connected components with a cycle, self-calls included; one
#     "<key>\t<member>" line per member.
#   scripts/callgraph-indirect.txt       indirect calls (dyn method, fn
#     pointer, vtable slot) inside our IR: one "<caller>\t<site>\t<calls>"
#     line per gated caller and each function holding indirect calls that it
#     reaches through ungated code (itself included), with the call count.
#   scripts/callgraph-address-taken.txt  pointer targets kept for review:
#     "address\t<name>" for a gated function whose address is written
#     anywhere but a direct call, "dyn-impl\t<name>" for a method of a gated
#     trait, whose vtable a host may build downstream.
# Known limitation: a reference edge starts at the function that writes the
# address, not at the one that calls through it. A function pointer or trait
# object handed out by a function off the recursive path (stored in a field,
# static, map or thread_local, or passed down as an argument from above the
# recursion) closes no cycle, even when the function it names recurses; the
# address-taken and indirect lists are where a reviewer checks that shape.
# Vtables a host builds downstream (dyn-impl) are not edges either.
#
# Usage: scripts/callgraph-gate.sh [--update | --self-test]
#   (none)       check the three lists against their baselines
#   --update     rewrite the three baselines from the current tree
#   --self-test  run the analyzer's unit tests, then gate the fixture crate
#                tools/callgraph/fixture: unchanged exits 0; each fixture
#                feature (direct, mutual, Once, OnceLock, LazyLock, derived
#                Debug and Display recursion, a second dyn impl, a new or a
#                second indirect call, a removed baselined cycle, and a
#                changed body of an existing Once, Display, scoped-thread or
#                catch_unwind callback) exits 1
# Emits debug IR (opt-level 0, one codegen unit, no debuginfo) for klisp with
# every feature but pipe (read from Cargo.toml) and with no features, and for
# klisp-capi with its default features; the analyzer (tools/callgraph, Rust,
# rustc-demangle) merges them by demangled name. Builds, IR and reports go to
# ./tmp/callgraph/. Exits 0 on pass, 1 on a baseline mismatch, 2 on a build,
# analyzer or setup error (a missing baseline included).
# Deps: nix (the repo flake); re-enters the dev shell when run outside it.
set -euo pipefail

root="$(git -C "$(dirname "${BASH_SOURCE[0]}")" rev-parse --show-toplevel)"
if [[ -z "${IN_NIX_SHELL:-}" ]]; then
  exec nix develop "$root" -c bash "$root/scripts/callgraph-gate.sh" "$@"
fi

mode="${1:-check}"
case "$mode" in
  check | --update | --self-test) ;;
  *)
    echo "usage: scripts/callgraph-gate.sh [--update | --self-test]" >&2
    exit 2
    ;;
esac

work="$root/tmp/callgraph"
target="$work/target"
analyzer="$target/release/klisp-callgraph"
lists=(cycles indirect address-taken)
baselines=(
  "$root/scripts/callgraph-baseline.txt"
  "$root/scripts/callgraph-indirect.txt"
  "$root/scripts/callgraph-address-taken.txt"
)
mkdir -p "$work"

build_analyzer() {
  cargo build --quiet --release --locked \
    --manifest-path "$root/tools/callgraph/Cargo.toml" --target-dir "$target" || exit 2
}

emit_ir() {
  local manifest="$1" package="$2" out="$3"
  shift 3
  if [[ ! -f "$out" ]]; then
    cargo clean --quiet --manifest-path "$manifest" --target-dir "$target" -p "$package" 2>/dev/null || true
  fi
  cargo rustc --quiet --locked --manifest-path "$manifest" --target-dir "$target" --lib "$@" -- \
    --emit=llvm-ir="$out" -C codegen-units=1 -C debuginfo=0 || exit 2
  if [[ ! -f "$out" ]]; then
    echo "callgraph-gate: rustc wrote no IR to $out" >&2
    exit 2
  fi
}

analyze() {
  local prefix="$1"
  shift
  "$analyzer" --cycles "$prefix-cycles.txt" --indirect "$prefix-indirect.txt" \
    --address-taken "$prefix-address-taken.txt" "$@" || exit 2
}

summary() {
  local prefix="$1"
  echo "callgraph: $(cut -f1 "$prefix-cycles.txt" | sort -u | wc -l | tr -d ' ') cycles" \
    "($(wc -l <"$prefix-cycles.txt" | tr -d ' ') member lines)," \
    "$(wc -l <"$prefix-indirect.txt" | tr -d ' ') indirect-call sites" \
    "($(awk -F'\t' '{n += $3} END {print n + 0}' "$prefix-indirect.txt") calls)," \
    "$(wc -l <"$prefix-address-taken.txt" | tr -d ' ') address-taken functions"
}

check() {
  local prefix="$1" status=0 index rc
  shift
  local wanted=("$@")
  summary "$prefix"
  for index in 0 1 2; do
    if [[ ! -f "${wanted[index]}" ]]; then
      echo "callgraph-gate: missing baseline ${wanted[index]}; run scripts/callgraph-gate.sh --update" >&2
      return 2
    fi
    rc=0
    diff -u -L "baseline ${lists[index]}" -L "current ${lists[index]}" \
      "${wanted[index]}" "$prefix-${lists[index]}.txt" || rc=$?
    if ((rc > 1)); then
      return 2
    fi
    if ((rc == 1)); then
      status=1
    fi
  done
  if [[ "$status" != 0 ]]; then
    echo "callgraph: FAIL: + lines are cycles, indirect-call sites or address-taken functions" \
      "the baseline lacks, - lines are baseline entries that no longer exist. Fix the code, or" \
      "run scripts/callgraph-gate.sh --update and commit the baseline change with its reason."
  fi
  return "$status"
}

klisp_features() {
  sed -n '/^\[features\]/,/^\[/p' "$root/Cargo.toml" |
    sed -nE 's/^([A-Za-z0-9_-]+) *=.*/\1/p' | grep -vx -e default -e pipe | paste -sd, -
}

gate() {
  local index
  build_analyzer
  emit_ir "$root/Cargo.toml" klisp "$work/klisp.ll" --features "$(klisp_features)"
  emit_ir "$root/Cargo.toml" klisp "$work/klisp-none.ll"
  emit_ir "$root/klisp-capi/Cargo.toml" klisp-capi "$work/klisp-capi.ll"
  analyze "$work/current" --crate klisp --crate klisp_capi \
    "$work/klisp.ll" "$work/klisp-none.ll" "$work/klisp-capi.ll"
  if [[ "$mode" == --update ]]; then
    for index in 0 1 2; do
      cp "$work/current-${lists[index]}.txt" "${baselines[index]}"
    done
    summary "$work/current"
    echo "callgraph: baselines rewritten: ${baselines[*]}"
  else
    check "$work/current" "${baselines[@]}"
  fi
}

analyze_fixture() {
  local variant="$1" features=()
  if [[ "$variant" != base ]]; then
    features=(--features "$variant")
  fi
  emit_ir "$root/tools/callgraph/fixture/Cargo.toml" callgraph-fixture "$work/fixture-$variant.ll" \
    ${features[@]+"${features[@]}"}
  analyze "$work/fixture-$variant" --crate callgraph_fixture "$work/fixture-$variant.ll"
}

self_test() {
  local failed=0 variant want got index expected
  expected="callgraph: 1 cycles (2 member lines), 15 indirect-call sites (15 calls), 6 address-taken functions"
  cargo test --quiet --locked --manifest-path "$root/tools/callgraph/Cargo.toml" --target-dir "$target" || exit 2
  build_analyzer
  analyze_fixture base
  if [[ "$(summary "$work/fixture-base")" != "$expected" ]]; then
    echo "FAIL self-test base: want '$expected' (see the fixture's crate doc)"
    summary "$work/fixture-base"
    failed=1
  fi
  for index in 0 1 2; do
    cp "$work/fixture-base-${lists[index]}.txt" "$work/fixture-baseline-${lists[index]}.txt"
  done
  for variant in base:0 extra-self:1 extra-mutual:1 extra-indirect:1 without-tree:1 \
    second-indirect:1 dyn-second-impl:1 debug-ref:1 display-ref:1 once:1 once-lock:1 lazy:1 \
    once-recursive:1 display-recursive:1 scope-recursive:1 catch-recursive:1; do
    want="${variant#*:}"
    variant="${variant%%:*}"
    analyze_fixture "$variant"
    got=0
    check "$work/fixture-$variant" "$work/fixture-baseline-cycles.txt" \
      "$work/fixture-baseline-indirect.txt" "$work/fixture-baseline-address-taken.txt" || got=$?
    if [[ "$got" == "$want" ]]; then
      echo "PASS self-test $variant: exit $got"
    else
      echo "FAIL self-test $variant: exit $got, want $want"
      failed=1
    fi
  done
  return "$failed"
}

if [[ "$mode" == --self-test ]]; then
  self_test
else
  gate
fi
