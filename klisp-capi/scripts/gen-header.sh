#!/usr/bin/env bash
# Regenerate klisp-capi/include/klisp.h with cbindgen, or check it for drift.
#
# Usage: klisp-capi/scripts/gen-header.sh [--check] [--out FILE] [<cargo feature flags>]
#   --check        write to <repo>/tmp/klisp-capi/klisp.h and diff -u it against
#                  the committed header; exit 1 on any difference.
#   --out FILE     write the header to FILE instead of include/klisp.h.
#   feature flags  --no-default-features, --features LIST, --all-features; they
#                  pick the KLISP_FEATURE_* defines. The committed header is the
#                  default-feature build.
# Deps: cargo and cbindgen (the repo flake dev shell: `nix develop -c ...`), or
# the programs named by the CARGO and CBINDGEN environment variables.
set -euo pipefail
cargo="${CARGO:-cargo}"
cbindgen="${CBINDGEN:-cbindgen}"

crate="$(cd "$(dirname "$0")/.." && pwd)"
root="$(cd "$crate/.." && pwd)"
committed="$crate/include/klisp.h"
work="$root/tmp/klisp-capi"

check=false
out="$committed"
feature_flags=()
while (($#)); do
  case "$1" in
    --check) check=true ;;
    --out) out="${2:?--out needs a file}"; shift ;;
    --no-default-features | --all-features) feature_flags+=("$1") ;;
    --features) feature_flags+=("$1" "${2:?--features needs a list}"); shift ;;
    *) echo "gen-header.sh: unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done
if $check; then
  out="$work/klisp.h"
fi

mkdir -p "$work"
features="$("$cargo" tree --manifest-path "$crate/Cargo.toml" -e normal --depth 0 -f '{f}' \
  "${feature_flags[@]+"${feature_flags[@]}"}")"

defines="/* Cargo features of the build this header describes. */"
IFS=, read -r -a enabled <<<"$features"
for feature in "${enabled[@]+"${enabled[@]}"}"; do
  [[ "$feature" == default ]] && continue
  name="$(printf '%s' "$feature" | tr 'a-z-' 'A-Z_')"
  defines+=$'\n'"#define KLISP_FEATURE_$name 1"
done

config="$(mktemp "$work/cbindgen.toml.XXXXXX")"
trap 'rm -f "$config"' EXIT
{
  printf 'after_includes = """\n\n%s"""\n\n' "$defines"
  cat "$crate/cbindgen.toml"
} >"$config"

"$cbindgen" --quiet --config "$config" --output "$out" "$crate"

if $check; then
  diff -u "$committed" "$out"
fi
