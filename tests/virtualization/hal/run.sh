#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")"/../../..
fixture=tests/virtualization/hal
dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
target=aarch64-unknown-none-softfloat
rustc --edition 2024 -O --crate-type=rlib --crate-name glenda_core kernel/core/src/lib.rs -o "$dir/libhost_core.rlib"
rustc --edition 2024 --test --extern "glenda_core=$dir/libhost_core.rlib" "$fixture/gic.rs" -o "$dir/check"
"$dir/check"
rustc --edition 2024 --target "$target" -O --crate-type=rlib --crate-name glenda_core kernel/core/src/lib.rs -o "$dir/libglenda_core.rlib"
rustc --edition 2024 --target "$target" -O --extern "glenda_core=$dir/libglenda_core.rlib" -Clink-arg=-T"$fixture/test.ld" "$fixture/host.rs" -o "$dir/host"
llvm-objcopy -O binary "$dir/host" "$dir/host.bin"
if [[ -z ${GLENDA_XNU:-} ]]; then
    bash tests/virtualization/khi/build.sh "$dir/khi"
fi
go run "$fixture/monitor.go" "$dir/host.bin" "${1:-target/v1/linux/arch/arm64/boot/Image}" "${2:-target/v1/linux/initramfs.cpio}" "${GLENDA_XNU:-$dir/khi}"
