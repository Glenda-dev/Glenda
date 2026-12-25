#!/usr/bin/env bash
# Build the public core API directly, as in core.sh. No dependency downloads.
set -euo pipefail
cd "$(dirname "$0")/../.."
out=${1:?usage: tests/bench/call.sh NEW_OUTPUT CALLER_CPU PEER_CPU [OTHER_NODE_CPU]}
shift
test "$#" -ge 2
mkdir -p "$(dirname "$out")"
mkdir "$out"
rustc +nightly -Vv > "$out/compiler.txt"
cc=(taskset -c "$1" rustc +nightly --edition=2024 -O)
"${cc[@]}" --crate-name glenda_core --crate-type rlib kernel/core/src/lib.rs -o "$out/libglenda_core.rlib"
cc+=(tests/bench/call.rs --extern "glenda_core=$out/libglenda_core.rlib")
"${cc[@]}" --test -o "$out/micro"
"${cc[@]}" -Cpanic=abort -o "$out/ping"
taskset -c "$1" "$out/micro" --test-threads=1
python3 -B tests/bench/call.py "$out" "$@"
