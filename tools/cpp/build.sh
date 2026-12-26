#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
export LC_ALL=C
[[ $# == 2 ]] || exit 2
case "$1" in
    x86_64) machine="Advanced Micro Devices X86-64" ;;
    aarch64) machine=AArch64 ;;
    loongarch64) machine=LoongArch ;;
    riscv64) machine=RISC-V ;;
    *) exit 2 ;;
esac
out=$(realpath -m "$2")
[[ $out == "$PWD/target/"* ]]
dir=target/cpp/$1
cmake -S . -B "$dir" -G Ninja -DGLENDA_ARCH="$1" -DCMAKE_SYSTEM_NAME=Generic \
    -DCMAKE_TRY_COMPILE_TARGET_TYPE=STATIC_LIBRARY -DCMAKE_CXX_COMPILER=clang++ \
    -DCMAKE_CXX_COMPILER_TARGET="$1-unknown-none-elf"
cmake --build "$dir" --target driver
file=$dir/virtio-blk.elf
mkdir -p "$(dirname "$out")"
llvm-readelf -hlrd "$file" > "$out.audit"
grep -Eq "Machine: +$machine" "$out.audit"
grep -Eq 'Type: +DYN' "$out.audit"
grep -Fq "UNIX - System V" "$out.audit"
grep -Fq 'There are no relocations' "$out.audit"
if grep -Eq 'NEEDED|TEXTREL|INTERP| TLS |RWE' "$out.audit"; then exit 1; fi
[[ $(llvm-nm -D --format=just-symbols "$file") == glenda_entry ]]
if [[ ! "$file" -ef "$out" ]]; then cp "$file" "$out"; fi
