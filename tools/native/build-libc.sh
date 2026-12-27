#!/usr/bin/env bash
set -euo pipefail
tools=$(cd "$(dirname "$0")" && pwd)
arch=${3:-aarch64}
source "$tools/target.sh"
sdk=$tools/../../runtime/native
source_archive=$(realpath "${1:?path to musl-1.2.6.tar.gz}")
mkdir -p "${2:?output directory}"
out=$(realpath "$2")
echo "d585fd3b613c66151fc3249e8ed44f77020cb5e6c1e635a616d3f9f82460512a  $source_archive"|sha256sum -c -
cd "$out"
mkdir musl
tar xzf "$source_archive" --strip-components=1 -C musl
python3 -B "$tools/musl.py" musl "$arch" "${target_flags[*]}"
flags=(--edition=2024 --target "$target" -C panic=abort -C opt-level=s -C relocation-model=pic)
if [[ $arch == loongarch64 && ${GLENDA_MIGRATABLE:-off} == on ]]; then flags+=(-C target-feature=-lsx,-lasx); fi
rustc "${flags[@]}" --crate-type rlib --crate-name glenda_native "$sdk/src/lib.rs" -o libglenda_native.rlib
rustc "${flags[@]}" --crate-type staticlib -C lto=fat --extern glenda_native=libglenda_native.rlib "$sdk/musl/bridge.rs" -o libbridge.a
clang "${target_flags[@]}" -c "$sdk/invoke.S" -o invoke.o
clang "${target_flags[@]}" -DGLENDA_DSO -c "$sdk/safepoint.S" -o safepoint.o
make -C musl -j4 lib/libc.so lib/libc.a lib/glenda.o lib/Scrt1.o install-headers DESTDIR="$out/sysroot" >build.log
mkdir -p sysroot/lib
cp musl/lib/{libc.so,libc.a,Scrt1.o,glenda.o} invoke.o safepoint.o libbridge.a sysroot/lib/
ln -s libc.so "sysroot/lib/ld-glenda.so.1"
echo "$arch" >sysroot/arch
cp musl/COPYRIGHT sysroot/COPYRIGHT.musl
