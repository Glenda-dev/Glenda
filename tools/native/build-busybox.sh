#!/usr/bin/env bash
# Configure and link the upstream multicall binary using only the Glenda SDK.
set -euo pipefail
tools=$(cd "$(dirname "$0")" && pwd)
archive=$(realpath "${1:?busybox-1.38.0.tar.bz2}")
out=$(realpath "${2:?directory from build-libc.sh}")
export GLENDA_SYSROOT="$out/sysroot"
echo "34f9ea6ff8636f2c9241153b9114eefa9e65674a45318ae1ef95bb5f31c53bb2  $archive" | sha256sum -c -
# Default to the root directory mtime of the locked BusyBox archive.
# Kconfig uses UTC for AUTOCONF_TIMESTAMP, but local time in .config.
export SOURCE_DATE_EPOCH=${SOURCE_DATE_EPOCH:-1778638909} TZ=UTC
arch=$(cat "$GLENDA_SYSROOT/arch")
case "$arch" in
 aarch64) arch=arm64 ;;
 riscv64) arch=riscv ;;
 loongarch64) arch=loongarch ;;
 x86_64) ;;
 *) exit 2 ;;
esac
cd "$out"
mkdir busybox
tar xjf "$archive" -C busybox --strip-components=1
python3 -B "$tools/busybox.py" busybox
cd busybox
bb=(make -j4 ARCH="$arch" CC="$tools/cc" LD=ld.lld AR=llvm-ar NM=llvm-nm STRIP=llvm-strip OBJCOPY=llvm-objcopy)
"${bb[@]}" allnoconfig >../busybox.log 2>&1
sed -E 's/^CONFIG_([A-Z0-9_]+)=y$/s|^# CONFIG_\1 is not set$|CONFIG_\1=y|/' "$tools/../buildroot/busybox.config" > ../applets.sed
sed -i -f ../applets.sed -e 's|^CONFIG_BUSYBOX_EXEC_PATH=.*|CONFIG_BUSYBOX_EXEC_PATH="/bin/busybox"|' .config
"${bb[@]}" oldconfig </dev/null >>../busybox.log 2>&1
while read -r setting; do
    grep -Fxq "$setting" .config || { echo "BusyBox rejected $setting" >&2; exit 1; }
done < "$tools/../buildroot/busybox.config"
"${bb[@]}" busybox_unstripped >>../busybox.log 2>&1
readelf -lW busybox_unstripped | grep -F '[Requesting program interpreter: /lib/ld-glenda.so.1]'
