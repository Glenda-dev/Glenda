#!/usr/bin/env bash
# Instrument the call boundary in private copies of Buildroot's libc.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
tools="$here/../../tools/native"
source_tree=$(realpath "${1:?Buildroot output/glenda}")
stage=${2:?new test staging tree}
tmp=$(mktemp -d)
trap 'rm -r -- "$tmp"' EXIT
"$tools/make-root.sh" "$source_tree" "$stage" tls
for isa in aarch64 loongarch64 riscv64 x86_64; do
    orig=$source_tree/fat-$isa
    sdk=$tmp/$isa
    mkdir "$sdk"
    cp -a "$orig"/{musl,sysroot,libbridge.a,invoke.o,safepoint.o} "$sdk/"
    cp "$here/cuts.h" "$sdk/musl/src/env/"
    python3 - "$sdk/musl/src/env/glenda.c" <<'PY'
from pathlib import Path
import sys
p=Path(sys.argv[1])
source=p.read_text()
call='return __g_request(proxy, rx, method, (U)buf, n + start, result, size);'
if source.count(call)!=1 or source.count('static long send(')!=1:
    raise ValueError("unexpected libc adapter")
p.write_text(source.replace("static long send(", '#include "cuts.h"\nstatic long send(')
    .replace(call, "return disrupt(proxy, rx, name, method, buf, n + start, result, size, record);"))
PY
    make -C "$sdk/musl" -j2 lib/libc.so >/dev/null
    cp "$sdk/musl/lib/libc.so" "$sdk/sysroot/lib/"
    GLENDA_SYSROOT="$sdk/sysroot" "$tools/cc" "$here/cuts.c" -o "$sdk/probe"
    llvm-strip --strip-unneeded -o "$stage/$isa/init" "$sdk/probe"
    llvm-strip --strip-unneeded -o "$stage/$isa/lib/ld-glenda.so.1" "$sdk/sysroot/lib/libc.so"
done
printf 'cuts\0' > "$stage/etc/glenda/argv"
