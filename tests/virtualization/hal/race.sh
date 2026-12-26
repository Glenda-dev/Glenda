#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"/../../..
fixture=tests/virtualization/hal
dir=$(mktemp -d)
trap 'find "$dir" -type f -delete; rmdir "$dir"' EXIT
target=aarch64-unknown-none-softfloat
rustc --edition 2024 --target "$target" -O --crate-type=rlib --crate-name glenda_core kernel/core/src/lib.rs -o "$dir/libglenda_core.rlib"
rustc --edition 2024 --target "$target" -O --extern "glenda_core=$dir/libglenda_core.rlib" --cfg vm1_race -Clink-arg=-T"$fixture/test.ld" "$fixture/host.rs" -o "$dir/host"
llvm-objcopy -O binary "$dir/host" "$dir/host.bin"
timeout 30 qemu-system-aarch64 -M virt,virtualization=on,gic-version=3 -cpu neoverse-n1 -smp 1 -m 1024 -nographic -nodefaults -serial stdio -kernel "$dir/host.bin" | tee "$dir/log"
grep -q '^VM1_RACE PASS ' "$dir/log"
