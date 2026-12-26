#!/usr/bin/env bash
# Build a separate executable against the same four migratable sysroots.
set -euo pipefail
tools=$(cd "$(dirname "$0")" && pwd)
web=$(realpath "${1:?build-web.sh output directory}")
stage=${2:?new staging directory}
mkdir -- "$stage"
cp -a "$web/sendfile-off/." "$stage/"
for isa in x86_64 aarch64 riscv64 loongarch64; do
    GLENDA_MIGRATABLE=on GLENDA_SYSROOT="$web/fat-$isa/sysroot" \
        "$tools/cc" "$tools/../../tests/native/libc-move.c" -o "$stage/$isa/init"
done
