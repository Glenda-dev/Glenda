#!/bin/sh
set -eu
# Use an authenticated x86_64 Alpine musl sysroot (including musl-dev).
root=${1:?pass the prepared Alpine x86_64 sysroot}
out=${2:?pass a private output directory}
mkdir -p "$out"
for name in x86 events accounting; do
    clang --target=x86_64-linux-musl --sysroot="$root" -fuse-ld=lld -std=c11 \
        -Wall -Wextra -Werror -O2 -fPIE -pie -nostartfiles -nodefaultlibs \
        -Wl,-z,now,-z,relro,-z,noexecstack -Wl,--dynamic-linker=/lib/ld-musl-x86_64.so.1 \
        "$root/usr/lib/Scrt1.o" "$root/usr/lib/crti.o" "tests/apps/$name.c" \
        "$root/usr/lib/libc.so" "$root/usr/lib/crtn.o" -o "$out/$name"
done
