#!/usr/bin/env bash
# Link the actual LLGo Receive and its private resume symbol to the Rust runtime.
set -euo pipefail
cd "$(dirname "$0")/../.."
arch=$1
dir=$2
flags=()
case "$arch" in
    x86_64) triple=x86_64-unknown-none; flags=(-mno-red-zone -mgeneral-regs-only) ;;
    aarch64) triple=aarch64-unknown-none-softfloat; flags=(-mgeneral-regs-only) ;;
    loongarch64) triple=loongarch64-unknown-none-softfloat; flags=(-mabi=lp64s -msoft-float) ;;
    riscv64) triple=riscv64imac-unknown-none-elf; flags=(-march=rv64imac -mabi=lp64) ;;
    *) exit 2 ;;
esac
src=tools/llgo/testdata
cc=(clang --target="$arch-unknown-none-elf" "${flags[@]}" -O2 -ffreestanding -ffunction-sections -fdata-sections)
audit=(python3 -B tools/llgo/check_frame.py "$dir/probe.ll" --arch "$arch")
python3 -B tools/llgo/test_frame.py "$dir/probe.ll"
"${audit[@]}" --retain "$dir/checked.ll"
"${cc[@]}" -c "$dir/checked.ll" -o "$dir/receive.o"
llvm-objcopy --globalize-symbol='glenda/tools/llgo/testdata.Receive$resume' "$dir/receive.o" "$dir/entry.o"
"${cc[@]}" -DGLENDA_RECEIVE -c "$src/start.S" -o "$dir/init.o"
rust=(rustc --edition 2024 --target "$triple" -Cpanic=abort -Copt-level=2 -Crelocation-model=static)
"${rust[@]}" --crate-name glenda_go_runtime --crate-type rlib runtime/go/src/lib.rs -o "$dir/libglenda_go_runtime.rlib"
"${rust[@]}" "$src/receive.rs" --extern glenda_go_runtime="$dir/libglenda_go_runtime.rlib" \
    -Clink-arg="$dir/init.o" -Clink-arg="$dir/entry.o" -Clink-arg=-static -Clink-arg=--gc-sections \
    -Clinker=ld.lld -o "$dir/check-receive"
"${audit[@]}" --object "$dir/receive.o" --linked "$dir/check-receive"
timeout 10 "qemu-$arch" "$dir/check-receive"
echo "$arch LLGo Receive, roots, resuspension and return passed"
