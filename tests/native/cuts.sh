#!/usr/bin/env bash
# Instrument the call boundary in private copies of Buildroot's libc.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
tools="$here/../../tools/native"
source_tree=$(realpath "${1:?Buildroot output/glenda}")
stage=${2:?new test staging tree}
tmp=$(mktemp -d)
trap 'rm -r -- "$tmp"' EXIT
case ${3:-} in
    ""|--pressure) "$tools/make-root.sh" "$source_tree" "$stage" tls ;;
    --web) mkdir "$stage"; cp -a "$source_tree"/sendfile-{off,on} "$stage/" ;;
    *) echo "unexpected option" >&2; exit 2 ;;
esac
for isa in aarch64 loongarch64 riscv64 x86_64; do
    orig=$source_tree/fat-$isa
    sdk=$tmp/$isa
    mkdir "$sdk"
    cp -a "$orig"/{musl,sysroot,libbridge.a,invoke.o,safepoint.o} "$sdk/"
    probe=cuts
    if [[ ${3:-} == --pressure ]]; then
        probe=control
        cp "$here/signal-replay.h" "$sdk/musl/src/env/"
    fi
    cp "$here/$probe.h" "$sdk/musl/src/env/"
    python3 - "$sdk/musl/src/env/glenda.c" "$probe" <<'PY'
from pathlib import Path
import sys
p=Path(sys.argv[1])
source=p.read_text()
if sys.argv[2] == 'control':
    call = 'return __g_request(proxy, rx, method, (U)buf, n + start, result, size);'
    if source.count(call) != 1 or source.count('static long send(') != 1:
        raise ValueError("unexpected Signals adapter")
    source = source.replace('static long send(', '#include "control.h"\nstatic long send(')
    source = source.replace(call, 'return observe_take(proxy, rx, method, buf, n + start, result, size);')
    anchors = {
               '  if (out[9] || out[10] || out[11] ||': '  fill_history(b, take, event, out);',
               '  td->result = (void *)out[8];': '  retry_after_ack(b, out);'}
    for mark, line in anchors.items():
        if source.count(mark) != 1:
            raise ValueError("unexpected join adapter")
        source = source.replace(mark, line+'\n'+mark)
    p.write_text(source)
    sys.exit()
call='return __g_request(proxy, rx, method, (U)buf, n + start, result, size);'
if source.count(call)!=1 or source.count('static long send(')!=1:
    raise ValueError("unexpected libc adapter")
p.write_text(source.replace("static long send(", '#include "cuts.h"\nstatic long send(')
    .replace(call, "return disrupt(proxy, rx, name, method, buf, n + start, result, size, record);"))
PY
    if [[ ${3:-} == --web ]]; then
        src=$sdk/musl/src/env
        { echo '#define GLENDA_WEB_CUTS'; cat "$here/cuts.c"; } > "$src/glenda_paired.c"
        sed -i '/exit(main(argc, argv, envp));/i\	extern int glenda_paired_start(void); glenda_paired_start();' "$src/__libc_start_main.c"
        make -C "$sdk/musl" -j2 lib/libc.so >/dev/null
        for variant in off on; do
            lib=$stage/sendfile-$variant/$isa/lib
            cp "$sdk/sysroot/lib/libtlsprobe.so" "$lib/"
            llvm-strip --strip-unneeded -o "$lib/ld-glenda.so.1" "$sdk/musl/lib/libc.so"
        done
        continue
    fi
    make -C "$sdk/musl" -j2 lib/libc.so >/dev/null
    cp "$sdk/musl/lib/libc.so" "$sdk/sysroot/lib/"
    GLENDA_SYSROOT="$sdk/sysroot" "$tools/cc" "$here/$probe.c" -o "$sdk/probe"
    llvm-strip --strip-unneeded -o "$stage/$isa/init" "$sdk/probe"
    llvm-strip --strip-unneeded -o "$stage/$isa/lib/ld-glenda.so.1" "$sdk/sysroot/lib/libc.so"
done
if [[ ${3:-} == --web ]]; then exit 0; fi
printf '%s\0' "$probe" > "$stage/etc/glenda/argv"
