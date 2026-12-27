#!/usr/bin/env bash
set -euo pipefail
tools=$(cd "$(dirname "$0")" && pwd)
app=$tools/../../tests/native
out=$(realpath "${1:?output directory from build-libc.sh}")
export GLENDA_SYSROOT=$out/sysroot
"$tools/cc" -static "$app/static.c" -o "$out/static"
"$tools/cc" "$app/start.c" -o "$out/start"
"$tools/cc" -DCHECK_DLOPEN "$app/start.c" -o "$out/dynamic"
"$tools/cc" "$app/threads.c" -o "$out/threads"
"$tools/cc" "$app/tls.c" -o "$out/tls"
"$tools/cc" "$app/limits.c" -o "$out/limits"
"$tools/cc" "$app/io.c" -o "$out/io"
"$tools/cc" "$app/reuse.c" -o "$out/reuse"
"$tools/cc" "$app/ports.c" -o "$out/ports"
"$tools/cc" "$app/pthread.c" -o "$out/pthread"
"$tools/cc" "$app/lifecycle.c" -o "$out/lifecycle"
"$tools/cc" "$app/fork.c" -Wl,--export-dynamic-symbol=__glenda_fork_contract_v1 -o "$out/fork"
arch=$(cat "$GLENDA_SYSROOT/arch")
source "$tools/target.sh"
clang "${target_flags[@]}" -ffreestanding -nostdinc -fPIC -c "$app/probe.c" -o "$out/probe.o"
ld.lld -shared -z now -z relro -soname libprobe.so "$out/probe.o" -o "$out/sysroot/lib/libprobe.so"
clang "${target_flags[@]}" -ffreestanding -nostdinc -fPIC -c "$app/tlslib.c" -o "$out/tlslib.o"
ld.lld -shared -z now -z relro -soname libtlsprobe.so "$out/tlslib.o" -o "$out/sysroot/lib/libtlsprobe.so"
for probe in tlslarge unresolved; do
    clang "${target_flags[@]}" -ffreestanding -nostdinc -fPIC -c "$app/$probe.c" -o "$out/$probe.o"
    ld.lld -shared -z relro -soname "lib$probe.so" "$out/$probe.o" -o "$out/sysroot/lib/lib$probe.so"
done
