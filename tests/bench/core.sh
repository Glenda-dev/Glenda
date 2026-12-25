#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
out=target/bench/core
mkdir -p "$out"
cpu=${CPU:-$(awk '/^Cpus_allowed_list:/ {split($2,a,/[-,]/); print a[1]}' /proc/self/status)}
pin=(taskset -c "$cpu")
rustc +nightly -Vv | tee "$out/compiler.txt"
echo "CPU=$cpu" | tee -a "$out/compiler.txt"
compile=("${pin[@]}" rustc +nightly --edition=2024 -O)
"${compile[@]}" --crate-name glenda_core --crate-type rlib kernel/core/src/lib.rs -o "$out/libglenda_core.rlib"
"${compile[@]}" --test tests/bench/core.rs --extern glenda_core="$out/libglenda_core.rlib" -o "$out/bench"
for run in 1 2 3; do
    "${pin[@]}" "$out/bench" --bench --test-threads=1 "$@" | tee "$out/run-$run.txt"
done
