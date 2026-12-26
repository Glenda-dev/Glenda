#!/usr/bin/env bash
# Build upstream Linux inside Glenda. All intermediate files remain on the
# work volume, so the same command can resume an interrupted build.
set -euo pipefail
export LC_ALL=C
checker=$(cd "$(dirname "$0")" && pwd)/linux_product.py
work=${LINUX_WORK:-/opt/work}
jobs=${LINUX_JOBS:-1}
arch=${1:-arm64}
[[ $# -le 1 && $jobs =~ ^[1-9][0-9]*$ && $work == /* ]] || exit 2
case "$arch" in
    aarch64|arm64) arch=arm64; goal=Image; image=arch/arm64/boot/Image ;;
    x86_64) goal=bzImage; image=arch/x86/boot/bzImage ;;
    riscv64|riscv) arch=riscv; goal=Image; image=arch/riscv/boot/Image ;;
    loongarch64|loongarch) arch=loongarch; goal=vmlinux.efi; image=arch/loongarch/boot/vmlinux.efi ;;
    *) echo "expected arm64, riscv64, loongarch64 or x86_64" >&2; exit 2 ;;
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
    elif [[ $arch == loongarch ]]; then
        # Use the uncompressed EFI stub and fixed DMW addresses for GDB.
        "$src/scripts/config" --file "$out/.config" -e EFI_STUB -d EFI_ZBOOT -d RELOCATABLE -d RANDOMIZE_BASE
    elif [[ $arch == riscv ]]; then
        # ARCH_RV64I selects the hidden 64BIT symbol. MMU excludes M-mode.
        "$src/scripts/config" --file "$out/.config" -d ARCH_RV32I -e ARCH_RV64I -e MMU
    fi
    build olddefconfig
    touch "$out/.tiny-configured"
fi
grep -qx 'CONFIG_64BIT=y' "$out/.config"
grep -qx "CONFIG_${arch^^}=y" "$out/.config"
if [[ $arch == riscv ]]; then
    for symbol in ARCH_RV64I MMU RISCV_SBI; do
        grep -qx "CONFIG_$symbol=y" "$out/.config"
    done
fi
build "$goal"
cd "$out"
python3 -B "$checker" "$arch"
sha256sum .config vmlinux "$image" | tee SHA256SUMS
