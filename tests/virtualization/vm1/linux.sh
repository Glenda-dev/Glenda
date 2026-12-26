#!/usr/bin/env bash
# An out-of-tree build of the unmodified Linux 6.18 arm64 guest.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
output=$(realpath -m "${1:?usage: linux.sh OUTPUT [linux-6.18.tar.xz]}")
mkdir -p "$output"
src="$output/source"
obj="$output/linux"
mkdir -p "$obj"
archive=${2:-$output/linux-6.18.tar.xz}
if [[ ! -f $archive && $# -eq 1 ]]; then
    curl -fsSL --retry 3 https://cdn.kernel.org/pub/linux/kernel/v6.x/linux-6.18.tar.xz -o "$archive.partial"
    mv "$archive.partial" "$archive"
fi
echo "9106a4605da9e31ff17659d958782b815f9591ab308d03b0ee21aad6c7dced4b  $archive" | sha256sum -c -
if [[ ! -f $src/.glenda-6.18 ]]; then
    mkdir "$src"
    tar -xf "$archive" -C "$src" --strip-components=1
    touch "$src/.glenda-6.18"
fi
export LC_ALL=C KBUILD_BUILD_TIMESTAMP='2025-11-30 00:00:00 UTC'
export KBUILD_BUILD_USER=glenda KBUILD_BUILD_HOST=vm1 KBUILD_BUILD_VERSION=1
cp "$here/linux-6.18.config" "$obj/.config"
build=(make -s -C "$src" ARCH=arm64 LLVM=1 O="$obj")
"${build[@]}" olddefconfig
"${build[@]}" -j"${GLENDA_BUILD_JOBS:-8}" Image
sha256sum "$obj/arch/arm64/boot/Image"
