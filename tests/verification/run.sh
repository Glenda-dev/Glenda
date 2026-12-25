#!/bin/sh
set -eu
cd "$(dirname "$0")/../.."
out="$PWD/target/verification"
mkdir -p "$out"
export TMPDIR="$out"
rustc --edition 2024 --crate-type rlib --crate-name glenda_core -O -C overflow-checks=yes kernel/core/src/lib.rs -o "$out/libglenda_core.rlib"
rustc --edition 2024 --test -O -C overflow-checks=yes tests/verification/check.rs --extern glenda_core="$out/libglenda_core.rlib" -o "$out/check"
"$out/check" --nocapture --test-threads=1
