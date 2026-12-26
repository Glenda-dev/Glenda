#!/usr/bin/env bash
# Requires one prior resolve.sh invocation.
set -euo pipefail
cd "$(dirname "$0")/../.."
tools/llgo/test-resolve.sh
tools/llgo/test-ir.sh
host=target/host/llgo
rev=${GLENDA_LLGO_REV-$(cat "$host/revision")}
[[ $rev =~ ^[a-f0-9]{40}$ ]]
# Receive is a separate, audited runtime harness. Its IR and execution.elf
# are never linked together. Keep testing the product revision on the leaf.
probe=$rev
if [[ $rev != 36993b18d86e4b77221249972831fdeec2773038 ]]; then
    probe=$(tools/llgo/resolve.sh "${1:---offline}" --diagnostic)
fi
echo "LLGo execution $rev, Receive diagnostic $probe"
export GOWORK=off GOPROXY=off GOSUMDB=off GOTOOLCHAIN=local LC_ALL=C
go test ./services/executive/execution
export GLENDA_LLGO_REV="$rev"
src=$PWD/tools/llgo/testdata
read -ra arches <<< "${GLENDA_TEST_ARCHES:-aarch64 riscv64}"
for arch in "${arches[@]}"; do
    [[ $arch == aarch64 || $arch == riscv64 || $arch == x86_64 || $arch == loongarch64 ]] || exit 2
    dir=$PWD/target/llgo-test/$arch
    tools/llgo/build.sh "$arch" "$dir/execution.elf" --offline
    tools/llgo/ir.sh "$host/llgo.$probe" -cache-dir "$host/cache/$probe/$arch" -O2 -gc precise -coro stackless \
        -triple "$arch-unknown-none-elf" -o "$dir/probe.ll" ./tools/llgo/testdata
    tools/llgo/receive.sh "$arch" "$dir"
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
        if [[ $arch == aarch64 || $arch == x86_64 ]]; then
            root=$(realpath "$src/../../..")
            bash "$root/tools/llgo/leaf.sh" "$arch" crc32c "$dir/leaf-$arch-crc32c.o"
            clang --target="$arch-unknown-none-elf" -mgeneral-regs-only -O2 -ffreestanding -c "$src/crc.c"
            ld.lld --gc-sections -static -o check-crc crc.o start.o "leaf-$arch-crc32c.o"
            if [[ $arch == aarch64 ]]; then
                timeout 10 qemu-aarch64 -cpu cortex-a72 ./check-crc
            else
                # Simulate a CPU without the hypervisor flag for the positive vector.
                timeout 10 qemu-x86_64 -cpu max,-hypervisor ./check-crc
                for cpu in max max,-hypervisor,-sse4.2; do
                    rc=0
                    timeout 10 qemu-x86_64 -cpu "$cpu" ./check-crc || rc=$?
                    [[ $rc == 3 ]] # Declined, not SIGILL or a failed vector.
                done
            fi
            echo "$arch CRC32C alignment, length and chained state checks passed"
        fi
    )
done
