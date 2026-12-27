#!/usr/bin/env bash
# Run in a dedicated step on GitHub's x86-64 ubuntu-24.04 runner.
set -euo pipefail
cd "$(dirname "$0")/../.."
: "${GITHUB_PATH:?}" "${GITHUB_ENV:?}"
[[ $(uname -m) == x86_64 && $(lsb_release -sc) == noble ]]

mkdir -p target/ci-bootstrap target/host/llgo
stage=$(mktemp -d "$PWD/target/ci-bootstrap/setup.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT

fetch() {
    local url=$1 file=$2 digest=$3
    curl -fsSL --retry 4 "$url" -o "$file"
    printf '%s  %s\n' "$digest" "$file" | sha256sum --check
}

fetch https://apt.llvm.org/llvm-snapshot.gpg.key "$stage/llvm.asc" \
    8b2a587ffd672c4687e7581dad4b2f6c1bb2ad6b480cd9771ba2ff48e0b8c75d
sudo install -m 644 "$stage/llvm.asc" /etc/apt/keyrings/glenda-llvm.asc
echo 'deb [signed-by=/etc/apt/keyrings/glenda-llvm.asc] https://apt.llvm.org/noble/ llvm-toolchain-noble-23 main' \
    | sudo tee /etc/apt/sources.list.d/glenda-llvm.list
sudo apt-get -o Acquire::Retries=3 update
sudo apt-get -o Acquire::Retries=3 install -y --no-install-recommends \
    build-essential cmake ninja-build device-tree-compiler bzip2 fdisk util-linux uuid-dev dosfstools zstd python3 jq \
    'clang-23=1:23.1.8*' 'lld-23=1:23.1.8*' 'llvm-23=1:23.1.8*'

export RUSTUP_TOOLCHAIN=nightly-2026-12-24
rustup toolchain install "$RUSTUP_TOOLCHAIN" --profile minimal --no-self-update \
    --target riscv64imac-unknown-none-elf,aarch64-unknown-none-softfloat,aarch64-unknown-uefi,x86_64-unknown-none,x86_64-unknown-uefi,loongarch64-unknown-none-softfloat
cargo fetch --locked
cargo fetch --locked --manifest-path services/network/network/Cargo.toml

prefix="$PWD/target/ci-bootstrap"
fetch https://dl.google.com/go/go1.27.5.linux-amd64.tar.gz "$stage/go.tar.gz" \
    174b28eaedab04ef98bf14ee72d24122d14f66fcde618c76028b61d9f88fff91
tar -xzf "$stage/go.tar.gz" -C "$prefix"

# Noble's mtools predates the reproducible FAT timestamps used by media.rs.
fetch https://ftp.gnu.org/gnu/mtools/mtools-4.0.50.tar.bz2 "$stage/mtools.tar.bz2" \
    f3a58e6cfc2634b03c240442548e3b00103692357afc28e1e7104744dd6478b5
tar -xjf "$stage/mtools.tar.bz2" -C "$stage"
(
    cd "$stage/mtools-4.0.50"
    ./configure --without-x
    make -j2 mtools
    install -Dm755 mtools "$prefix/bin/mtools"
    for tool in mformat mmd mcopy; do ln -sf mtools "$prefix/bin/$tool"; done
)

export GOTOOLCHAIN=local GOROOT="$prefix/go"
export PATH="$GOROOT/bin:$prefix/bin:/usr/lib/llvm-23/bin:$PATH"
printf '%s\n' /usr/lib/llvm-23/bin "$prefix/bin" "$GOROOT/bin" >> "$GITHUB_PATH"
printf 'RUSTUP_TOOLCHAIN=%s\nGOROOT=%s\nGOTOOLCHAIN=local\n' "$RUSTUP_TOOLCHAIN" "$GOROOT" >> "$GITHUB_ENV"
rustc -Vv
go version
go mod download
clang --version
ld.lld --version
mformat -V

# Seed the offline resolver with its audited revision, never a moving dev branch.
rev=36993b18d86e4b77221249972831fdeec2773038
fetch "https://codeload.github.com/xgo-dev/llgo/tar.gz/$rev" "$stage/$rev.tar.gz" \
    c9d188d858d0da3d673144287e67a9fb225ee36b66a429f87118722d6abe0a14
tar -xzf "$stage/$rev.tar.gz" -C "$stage"
(cd "$stage/llgo-$rev" && GOWORK=off go mod download)
mv "$stage/$rev.tar.gz" target/host/llgo/
printf '%s\n' "$rev" > target/host/llgo/revision
bash tools/prepare-genfw.sh
