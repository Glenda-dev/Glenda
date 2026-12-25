#!/usr/bin/env bash
# Requires one prior resolve.sh invocation.
set -euo pipefail
cd "$(dirname "$0")/../.."
export GOWORK=off GOPROXY=off GOSUMDB=off GOTOOLCHAIN=local LC_ALL=C
go test ./services/executive/execution
host=target/host/llgo
rev=${GLENDA_LLGO_REV-$(cat "$host/revision")}
export GLENDA_LLGO_REV="$rev"
src=$PWD/tools/llgo/testdata
read -ra arches <<< "${GLENDA_TEST_ARCHES:-aarch64 riscv64}"
for arch in "${arches[@]}"; do
    [[ $arch == aarch64 || $arch == riscv64 || $arch == x86_64 ]] || exit 2
    dir=$PWD/target/llgo-test/$arch
    tools/llgo/build.sh "$arch" "$dir/execution.elf" --offline
    "$host/llgo.$rev" ir -cache-dir "$host/cache/$rev/$arch" -O2 -gc precise -coro stackless \
        -triple "$arch-unknown-none-elf" -o "$dir/probe.ll" ./tools/llgo/testdata
    python3 tools/llgo/check_frame.py "$dir/probe.ll"
    (
        cd "$dir"
        # This harness relocates the exact leaf machine code from the linked
        # service to an unrelated address. Entry must be the first text byte.
        entry=$(llvm-nm -D execution.elf | awk '/ T glenda_entry$/{print $1}')
        base=$(llvm-objdump -h execution.elf | awk '$2==".text"{print $4}')
        [[ -n $entry && $entry == "$base" ]]
        llvm-objcopy --dump-section .text=entry.bin execution.elf check.elf
        clang --target="$arch-unknown-none-elf" -O2 -ffreestanding -c "$src/check.c" "$src/start.S"
        ld.lld -static -o check check.o start.o
        timeout 10 "qemu-$arch" ./check
        echo "$arch execution entry passed"
        if [[ $arch == aarch64 ]]; then
            rustc --edition 2024 --crate-name glenda_leaf_rt --crate-type lib --emit=obj \
                --target aarch64-unknown-none-softfloat --cfg glenda_crc32c -Cpanic=abort \
                -Copt-level=2 -Crelocation-model=pic -Ccode-model=small \
                "$src/../../../runtime/go/leaf.rs" -o helpers.o
            clang --target=aarch64-unknown-none-elf -mgeneral-regs-only -O2 -ffreestanding -c "$src/crc.c"
            ld.lld --gc-sections -static -o check-crc crc.o start.o helpers.o
            timeout 10 qemu-aarch64 -cpu cortex-a72 ./check-crc
            echo "$arch CRC32C alignment, length and chained state checks passed"
        fi
    )
done
