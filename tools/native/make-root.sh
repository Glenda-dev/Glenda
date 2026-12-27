#!/usr/bin/env bash
# Build a staging tree for xtask. Only ELF files vary by ISA.
set -euo pipefail
base=$(realpath "${1:?directory containing fat-<isa> SDK builds}")
stage=${2:?new staging directory}
program=${3:?choose read, static, start, dynamic, threads, tls, reuse, ports, pthread, limits, fork, io, lifecycle, nginx, system or shell}
shift 3
tests=$(cd "$(dirname "$0")/../../tests/native" && pwd)
case "$program" in
    read) name=native-read ;;
    start|dynamic) name=native-start ;;
    static|threads|tls|reuse|ports|pthread|limits|fork|io|nginx|lifecycle) name=$program ;;
    system) name=/bin/busybox; set -- ash /etc/init.d/rcS "$@" ;;
    shell) name=/bin/busybox; set -- ash -i "$@" ;;
    *) echo "unknown native program $program" >&2; exit 2 ;;
esac
mkdir -- "$stage"
mkdir -p "$stage/etc/glenda"
printf '%s\0' "$name" "$@" > "$stage/etc/glenda/argv"
system=no
if [[ $program == system || $program == shell || $program == lifecycle ]]; then
    system=yes
    cp -R "$tests/../../tools/buildroot/root/." "$stage"
    printf '%s\0' PATH=/bin:/usr/sbin:/usr/bin HOME=/ TERM=vt100 > "$stage/etc/glenda/env"
    mkdir -p "$stage/usr/share/licenses"
    cp "$base/fat-aarch64/sysroot/COPYRIGHT.musl" "$stage/usr/share/licenses/"
    cp "$base/fat-aarch64/busybox/LICENSE" "$stage/usr/share/licenses/LICENSE.busybox"
    cp "$base/fat-aarch64/nginx/LICENSE" "$stage/usr/share/licenses/LICENSE.nginx"
fi
if [[ $program == nginx || $program == threads || $program == tls || $program == reuse || $program == ports || $program == pthread || $program == limits || $program == fork || $program == io || $system == yes ]]; then
    printf 'unix-v1\n' > "$stage/etc/glenda/services"
fi
if [[ $program == static ]]; then
    printf 'unix-v1\n' > "$stage/etc/glenda/services"
    printf 'musl-static-v1\n' > "$stage/etc/glenda/runtime"
elif [[ $program == read ]]; then
    # Exercise a 4 KiB read starting at byte 8192 of a shared resource.
    python3 -c 'import sys; sys.stdout.buffer.write(bytes(8192)+b"G"+bytes(4094)+b"A")' > "$stage/input"
elif [[ $program == nginx || $system == yes ]]; then
    dir=$stage/usr/local/nginx
    printf "0.0.0.0:8080\n" > "$stage/etc/glenda/listeners"
    install -Dm644 "$tests/nginx/nginx.conf" "$dir/conf/nginx.conf"
    install -Dm644 "$tests/nginx/index.html" "$dir/html/index.html"
    case ${GLENDA_NGINX_DEBUG:-off} in
        on) sed -i 's/error_log stderr info;/error_log stderr debug;/' "$dir/conf/nginx.conf" ;;
        off) ;;
        *) echo "GLENDA_NGINX_DEBUG must be on or off" >&2; exit 2 ;;
    esac
    case ${GLENDA_SENDFILE:-off} in
        on) sed -i 's/sendfile off;/sendfile on;/' "$dir/conf/nginx.conf" ;;
        off) ;;
        *) echo "GLENDA_SENDFILE must be on or off" >&2; exit 2 ;;
    esac
    python3 -c 'import sys; sys.stdout.buffer.write((bytes(range(251))*1045)[:(256<<10)+37])' > "$dir/html/blocks.bin"
    install -Dm644 "$tests/nginx/.keep" "$dir/logs/.keep"
fi
for isa in aarch64 riscv64 x86_64 loongarch64; do
    out=$stage/$isa
    mkdir "$out"
    if [[ $program == read ]]; then
        "$tests/build.sh" "$isa" "$out/init"
        continue
    fi
    sdk=$base/fat-$isa
    init=$sdk/$program
    if [[ $program == static ]]; then
        llvm-strip --strip-all --keep-symbol=__glenda_thread_start --keep-symbol=__glenda_signal_start -o "$out/init" "$init"
        continue
    fi
    if [[ $program == nginx ]]; then init=$sdk/nginx/objs/nginx; fi
    if [[ $system == yes ]]; then
        init=$sdk/busybox/busybox_unstripped
        mkdir -p "$out/bin" "$out/usr/sbin"
        llvm-strip --strip-unneeded -o "$out/bin/busybox" "$init"
        llvm-strip --strip-unneeded -o "$out/bin/sh" "$init"
        llvm-strip --strip-unneeded -o "$out/usr/sbin/nginx" "$sdk/nginx/objs/nginx"
        if [[ $program == lifecycle ]]; then init=$sdk/lifecycle; fi
    fi
    readelf -lW "$init" | grep -F '[Requesting program interpreter: /lib/ld-glenda.so.1]' >/dev/null
    mkdir "$out/lib"
    if [[ $program == tls ]]; then
        for obj in libtlsprobe.so libtlslarge.so libunresolved.so; do
            llvm-strip --strip-unneeded -o "$out/lib/$obj" "$sdk/sysroot/lib/$obj"
        done
    fi
    llvm-strip --strip-unneeded -o "$out/init" "$init"
    for obj in ld-glenda.so.1 libprobe.so; do
        llvm-strip --strip-unneeded -o "$out/lib/$obj" "$sdk/sysroot/lib/$obj"
    done
done
