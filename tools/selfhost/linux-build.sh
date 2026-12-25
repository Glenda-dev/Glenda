#!/usr/bin/env bash
# Build upstream Linux inside Glenda. All intermediate files remain on the
# work volume, so the same command can resume an interrupted build.
set -euo pipefail
export LC_ALL=C
work=${LINUX_WORK:-/opt/work}
jobs=${LINUX_JOBS:-1}
arch=${1:-arm64}
[[ $# -le 1 && $jobs =~ ^[1-9][0-9]*$ && $work == /* ]] || exit 2
case "$arch" in
    aarch64|arm64) arch=arm64; goal=Image; image=arch/arm64/boot/Image ;;
    x86_64) goal=bzImage; image=arch/x86/boot/bzImage ;;
    *) echo "expected arm64 or x86_64" >&2; exit 2 ;;
esac
cd "$work"
sha=b1a2562be56e42afb3f8489d4c2a7ac472ac23098f1ef1c1e40da601f54625eb
archive=linux-6.12.tar.xz
printf '%s  %s\n' "$sha" "$archive" | sha256sum -c -
src=$work/linux-6.12
out=$work/linux-out/$arch
if [[ ! -e $src && ! -L $src ]]; then
    stage=$work/.linux-6.12-unpack
    [[ ! -L $stage ]]
    mkdir -p "$stage"
    tar -xJf "$archive" --no-same-owner -C "$stage"
    printf '%s\n' "$sha" > "$stage/linux-6.12/.source-sha256"
    mv -T "$stage/linux-6.12" "$src"
    rmdir "$stage"
fi
[[ ! -L $src && $(cat "$src/.source-sha256") == "$sha" ]] || {
    echo "unexpected Linux source directory" >&2; exit 1;
}
mkdir -p "$out"
build() {
    make -C "$src" -j"$jobs" O="$out" ARCH="$arch" LLVM=1 "$@"
}
if [[ ! -f $out/.tiny-configured ]]; then
    build tinyconfig
    if [[ $arch == x86_64 ]]; then
        "$src/scripts/config" --file "$out/.config" -e 64BIT
    fi
    build olddefconfig
    touch "$out/.tiny-configured"
fi
grep -qx 'CONFIG_64BIT=y' "$out/.config"
grep -qx "CONFIG_${arch^^}=y" "$out/.config"
build "$goal"
cd "$out"
python3 - "$arch" "$image" <<'PY'
import os, struct, sys
arch, image = sys.argv[1:]
with open("vmlinux", "rb") as f:
    elf = f.read(64)
with open(image, "rb") as f:
    header = f.read(1024)
machine = 183 if arch == "arm64" else 62
if (not elf.startswith(b"\x7fELF\x02\x01\x01") or len(elf) != 64
        or struct.unpack_from("<HH", elf, 16) not in ((2, machine), (3, machine))
        or not struct.unpack_from("<Q", elf, 24)[0] or os.stat(image).st_size <= 1024):
    sys.exit("invalid vmlinux ELF or truncated kernel")
if arch == "arm64":
    if header[56:60] != b"ARM\x64":
        sys.exit("invalid arm64 Image")
elif header[510:512] != b"\x55\xaa" or header[514:518] != b"HdrS" or not header[566] & 1:
    sys.exit("invalid 64-bit x86 boot image")
print(f"Verified {arch} ELF64 machine={machine} and {image}")
PY
sha256sum .config vmlinux "$image" | tee SHA256SUMS
