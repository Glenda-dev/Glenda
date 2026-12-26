#!/usr/bin/env bash
set -euo pipefail
app=$(cd "$(dirname "$0")" && pwd)
sdk=$app/../../../runtime/native
out=${1:?output ELF}
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
flags=(--edition=2024 --target aarch64-unknown-none-softfloat -C panic=abort -C opt-level=s -C relocation-model=static)
rustc "${flags[@]}" --crate-name glenda_native --crate-type rlib "$sdk/src/lib.rs" -o "$tmp/libglenda_native.rlib"
for asm in entry invoke; do
  clang --target=aarch64-unknown-none-elf -c "$sdk/$asm.S" -o "$tmp/$asm.o"
done
rustc "${flags[@]}" --extern glenda_native="$tmp/libglenda_native.rlib" "$app/tool.rs" \
 -C linker=ld.lld -C link-arg="$tmp/entry.o" -C link-arg="$tmp/invoke.o" \
 -C link-arg="-T$app/tool.ld" -C link-arg=--no-relax -o "$out"
