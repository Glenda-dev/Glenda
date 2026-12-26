#!/usr/bin/env bash
set -euo pipefail
ext=$(cd "$(dirname "$0")" && pwd)
archive=$(realpath "${1:?Buildroot 2026.11 source archive}")
echo "55ca95e9c864403ebd87e346110a68d8c079644e9922cd886872674e4797d616  $archive" |sha256sum -c -
mkdir -p "${2:?build output}"
out=$(realpath "$2")
if [[ ! -f $out/buildroot-2026.11/Makefile ]]; then
    tar xJf "$archive" -C "$out"
fi
dl=$out/dl
if [[ $# -ge 3 ]]; then
    src=$(realpath "$3")
    install -Dm644 "$src/musl-1.2.6.tar.gz" "$dl/glenda-musl/musl-1.2.6.tar.gz"
    install -Dm644 "$src/busybox-1.38.0.tar.bz2" "$dl/glenda-busybox/busybox-1.38.0.tar.bz2"
    install -Dm644 "$src/release-1.30.9.tar.gz" "$dl/glenda-nginx/release-1.30.9.tar.gz"
fi
br=(make -C "$out/buildroot-2026.11" O="$out/output" BR2_EXTERNAL="$ext" BR2_DL_DIR="$dl")
"${br[@]}" glenda_defconfig
"${br[@]}" glenda-system
if [[ -n ${GLENDA_XTASK:-} ]]; then
    "$GLENDA_XTASK" rootfs "$out/output/images/glenda" -o "$out/output/images/glenda.cpio"
fi
python3 -B "$ext/manifest.py" "$out/output"
python3 -B "$ext/sysroot.py" "$out/output"
echo "$out/output/images/glenda"
