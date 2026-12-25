#!/bin/sh
# Build only the host ELF-to-PE converter from a verified EDK II source archive.
set -eu
cd "$(dirname "$0")/.."
dir="$PWD/target/host/tools"
mkdir -p "$dir"
cd "$dir"
exec 9>prepare-genfw.lock
flock 9
if [ -x edk2/BaseTools/Source/C/bin/GenFw ]; then exit 0; fi
version=edk2-stable202611
digest=3c1eb08dcd7e466cbd36776a40f588bcf9167ee99d77058a7125aebe03ed6d14
if [ ! -e edk2.tar.gz ]; then
    if [ "${1:-}" = --offline ]; then
        echo "offline build needs $dir/edk2.tar.gz ($version)" >&2
        exit 3
    fi
    curl --fail --location --silent --show-error --retry 3 \
        "https://codeload.github.com/tianocore/edk2/tar.gz/refs/tags/$version" -o edk2.tar.gz.part
    echo "$digest  edk2.tar.gz.part" | sha256sum --check
    mv edk2.tar.gz.part edk2.tar.gz
fi
echo "$digest  edk2.tar.gz" | sha256sum --check
stage=$(mktemp -d "$dir/build.XXXXXX")
trap 'rm -rf "$stage"' EXIT
tar --strip-components=1 -C "$stage" -xf edk2.tar.gz "edk2-$version/BaseTools/Source/C" "edk2-$version/MdePkg/Include"
src="$stage/BaseTools/Source/C"
mkdir -p "$src/bin" "$src/libs"
make -s -C "$src/Common" -j4
make -s -C "$src/GenFw" -j4
"$src/bin/GenFw" --version
mkdir -p edk2/BaseTools/Source/C/bin
mv "$src/bin/GenFw" edk2/BaseTools/Source/C/bin/GenFw
