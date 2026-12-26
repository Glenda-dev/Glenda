#!/usr/bin/env bash
set -euo pipefail
app=$(cd "$(dirname "$0")" && pwd)
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
rustc --edition=2024 --test "$app/../../runtime/native/src/lib.rs" -o "$tmp/sdk"
"$tmp/sdk"
rustc --edition=2024 --test "$app/policy.rs" -o "$tmp/policy"
"$tmp/policy"
for arch in x86_64 aarch64 riscv64 loongarch64; do
    "$app/build.sh" "$arch" "$tmp/read.elf"
    readelf -h "$tmp/read.elf" | grep -E 'Entry point address: +0x10000$'
    "$app/build.sh" "$arch" "$tmp/fixture" --qemu-fixture
    timeout 10 "qemu-$arch" "$tmp/fixture"
    echo "$arch GNA1 + File.read fixture passed"
done
