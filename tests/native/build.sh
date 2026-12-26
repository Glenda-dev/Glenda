#!/usr/bin/env bash
set -euo pipefail
root=$(cd "$(dirname "$0")/../.." && pwd)
sdk=$root/runtime/native
app=$root/tests/native
case "${1:-}" in
 x86_64) target=x86_64-unknown-none ;;
 aarch64) target=aarch64-unknown-none-softfloat ;;
 riscv64) target=riscv64imac-unknown-none-elf ;;
 loongarch64) target=loongarch64-unknown-none-softfloat ;;
 *) echo "usage: $0 {x86_64|aarch64|riscv64|loongarch64} output.elf" >&2; exit 2 ;;
esac
out=${2:?provide output ELF path}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
flags=(--edition=2024 --target "$target" -C panic=abort -C opt-level=s -C relocation-model=static)
rustc "${flags[@]}" --crate-name glenda_native --crate-type rlib "$sdk/src/lib.rs" -o "$tmp/libglenda_native.rlib"
asm=(--target="$1-unknown-none-elf")
case "$1" in
 riscv64) asm+=(-march=rv64imac -mabi=lp64) ;;
 loongarch64) asm+=(-mabi=lp64s) ;;
esac
clang "${asm[@]}" -c "$sdk/entry.S" -o "$tmp/entry.o"
program=read
case "${3:-}" in
 ""|--async|--move|--move-claim|--move-queued) if [[ -n ${3:-} ]]; then program=${3#--}; fi
     clang "${asm[@]}" -c "$sdk/invoke.S" -o "$tmp/invoke.o"
     link=(-C link-arg="-T$app/read.ld")
     if [[ $program == move-* ]]; then
         flags+=(--cfg "${program/-/_}")
         program=move
     fi
     if [[ $program == move ]]; then
         clang "${asm[@]}" -c "$sdk/safepoint.S" -o "$tmp/point.o"
         link+=(-C link-arg="$tmp/point.o")
     fi ;;
 --qemu-fixture)
     clang "${asm[@]}" -c "$app/fixture.S" -o "$tmp/setup.o"
     clang "${asm[@]}" -ffreestanding -Os -c "$app/fixture.c" -o "$tmp/invoke.o"
     link=(-C link-arg="$tmp/setup.o" -C link-arg=-efixture) ;;
 *) exit 2 ;;
esac
rustc "${flags[@]}" --extern glenda_native="$tmp/libglenda_native.rlib" "$app/$program.rs" \
 -C linker=ld.lld -C link-arg="$tmp/entry.o" -C link-arg="$tmp/invoke.o" \
 "${link[@]}" -C link-arg=--no-relax -o "$out"
