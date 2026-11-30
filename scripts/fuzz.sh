#!/usr/bin/env bash
set -euo pipefail

target="${1:?usage: scripts/fuzz.sh <target> [seconds]}"
seconds="${2:-300}"

exec cargo fuzz run "$target" -- -max_total_time="$seconds"
