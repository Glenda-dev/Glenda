#!/usr/bin/env bash
# Rebuild both native Nginx distributed fixtures from the locked archives.
set -euo pipefail
tools=$(cd "$(dirname "$0")" && pwd)
libc=$(realpath "${1:?musl-1.2.6.tar.gz}")
nginx=$(realpath "${2:?release-1.30.9.tar.gz}")
mkdir -- "${3:?new work directory}"
work=$(realpath "$3")
export GLENDA_NGINX_DEBUG=on GLENDA_MIGRATABLE=on
for isa in x86_64 aarch64 riscv64 loongarch64; do
    sdk=$work/fat-$isa
    "$tools/build-libc.sh" "$libc" "$sdk" "$isa"
    "$tools/build-probes.sh" "$sdk"
    "$tools/build-nginx.sh" "$nginx" "$sdk"
done
for mode in off on; do
    stage=$work/sendfile-$mode
    GLENDA_SENDFILE=$mode "$tools/make-root.sh" "$work" "$stage" nginx
    python3 -B "$tools/../../tests/native/web_profile.py" "$stage" > "$stage.json"
done
