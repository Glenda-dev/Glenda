#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
export LC_ALL=C
[[ $# == 2 ]] || exit 2
case "$1" in
    x86_64) machine="Advanced Micro Devices X86-64"; flags=(-mno-red-zone -mgeneral-regs-only) ;;
    aarch64) machine=AArch64; flags=(-mgeneral-regs-only) ;;
    loongarch64) machine=LoongArch; flags=(-mabi=lp64s -msoft-float) ;;
    riscv64) machine=RISC-V; flags=(-march=rv64imac -mabi=lp64) ;;
    *) exit 2 ;;
esac
out=$(realpath -m "$2")
[[ $out == "$PWD/target/"* ]]
mkdir -p "$(dirname "$out")"
clang++ --target="$1-unknown-none-elf" "${flags[@]}" -std=c++20 -fno-exceptions -frtti \
    -Wall -Wextra -Werror -O2 -ffreestanding -fPIC -fvisibility=hidden -fno-stack-protector \
    -ffunction-sections -fdata-sections -fno-unwind-tables -fno-asynchronous-unwind-tables \
    -Ilibs -c drivers/net/virtio-net/net.cpp -o "$out.o"
ld.lld -shared -z defs -z noexecstack -z max-page-size=4096 --no-gc-sections \
    --entry=glenda_entry -o "$out" "$out.o"
llvm-readelf -hlrd "$out" > "$out.audit"
grep -Eq "Machine: +$machine" "$out.audit"
grep -Eq 'Type: +DYN' "$out.audit"
grep -Fq "UNIX - System V" "$out.audit"
grep -Fq 'There are no relocations' "$out.audit"
if grep -Eq 'NEEDED|TEXTREL|INTERP| TLS |RWE' "$out.audit"; then exit 1; fi
[[ $(llvm-nm -D --format=just-symbols "$out") == glenda_entry ]]
