#!/usr/bin/env bash
# Positive and wrong-version -t trials differ only in their loaded DSO.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
tools="$here/../../tools/native"
source_tree=$(realpath "${1:?Buildroot output/glenda}")
mkdir "${2:?new pair of staging trees}"
root=$(realpath "$2")
tmp=$(mktemp -d)
trap 'rm -r -- "$tmp"' EXIT
for variant in matching previous outside; do
    delta=0
    if [[ $variant == previous ]]; then delta=1; fi
    stage=$root/$variant
    "$tools/make-root.sh" "$source_tree" "$stage" nginx -t
    directory=lib
    if [[ $variant == outside ]]; then directory=tmp; fi
    sed -i "1i load_module /$directory/ngx_version_probe.so;" "$stage/usr/local/nginx/conf/nginx.conf"
    for isa in aarch64 loongarch64 riscv64 x86_64; do
        sdk=$source_tree/fat-$isa
        (
            cd "$sdk/nginx"
            GLENDA_SYSROOT="$sdk/sysroot" "$tools/cc" -fPIC -DVERSION_DELTA="$delta" \
                -I src/core -I src/event -I src/event/modules -I src/event/quic -I src/os/unix \
                -I objs -I src/http -I src/http/modules -c "$here/version.c" -o "$tmp/probe.o"
        )
        ld.lld -shared -z now -z relro --no-undefined -soname ngx_version_probe.so \
            "$tmp/probe.o" -o "$stage/$isa/lib/ngx_version_probe.so"
    done
done
