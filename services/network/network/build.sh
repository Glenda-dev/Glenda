#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../../.."
[[ $# == 2 ]]
case "$1" in
    x86_64)
        rust=x86_64-unknown-none; model=small; flags=(-mno-red-zone -mgeneral-regs-only)
        # The distributed x86_64 core uses kernel code model. LLVM cannot
        # combine its bitcode with this small-model PIC leaf during LTO.
        export CARGO_PROFILE_RELEASE_LTO=off
        ;;
    aarch64) rust=aarch64-unknown-none-softfloat; model=small; flags=(-mgeneral-regs-only) ;;
    riscv64) rust=riscv64imac-unknown-none-elf; model=medium; flags=(-march=rv64imac -mabi=lp64) ;;
    *) exit 2 ;;
esac
dir=services/network/network
out=$(realpath -m "$2")
[[ $out == "$PWD/target/"* ]]
mkdir -p "$(dirname "$out")"
export GOWORK=off GOPROXY=off GOSUMDB=off GOTOOLCHAIN=local LC_ALL=C
host=target/host/llgo
rev=${GLENDA_LLGO_REV-$(cat "$host/revision")}
[[ $rev =~ ^[a-f0-9]{40}$ ]]
llgo=$host/llgo.$rev
triple=$1-unknown-none-elf
cargo_out="$PWD/target/cargo/network/$1"
RUSTFLAGS="-Crelocation-model=pic -Ccode-model=$model" cargo build --frozen --release \
    --manifest-path "$dir/Cargo.toml" --target "$rust" --target-dir "$cargo_out"
rustc --edition 2024 --crate-name glenda_leaf_rt --crate-type lib --emit=obj --target "$rust" \
    -Cpanic=abort -Copt-level=2 -Crelocation-model=pic -Ccode-model="$model" \
    runtime/go/leaf.rs -o "$out.rt.o"
"$llgo" ir -cache-dir "$host/cache/$rev/$1" -O2 -gc precise -coro stackless \
    -tags glendaguest -triple "$triple" -o "$out.ll" "./$dir/guest"
grep -Fxq "target triple = \"$triple\"" "$out.ll"
grep -Eq '^define i64 @glenda_entry\(i64 %[^,]+, i64 %[^)]+\)' "$out.ll"
clang --target="$triple" "${flags[@]}" -fPIC -ffreestanding -ffunction-sections \
    -fdata-sections -O2 -c "$out.ll" -o "$out.o"
ld.lld -shared -z defs -z noexecstack -z max-page-size=4096 --gc-sections \
    --entry=glenda_entry --version-script=tools/llgo/exports.map -o "$out" \
    "$out.o" "$out.rt.o" "$cargo_out/$rust/release/libglenda_ip.a"
llvm-readelf -hlrd "$out" > "$out.audit"
grep -Eq 'Type: +DYN' "$out.audit"
if grep -Eq 'NEEDED|TEXTREL|INTERP| TLS |RWE' "$out.audit"; then exit 1; fi
[[ $(llvm-nm -D --format=just-symbols "$out") == glenda_entry ]]
{
    printf 'llgo=%s\npatches=none\ntriple=%s\ncoro=stackless\ngc=precise\n' "$rev" "$triple"
    "$llgo" version
    clang --version | head -1
    ld.lld --version
    rustc --version
    cat "$host/$rev.tar.gz.sha256"
    sha256sum "$llgo" "$out" "$dir/Cargo.lock"
} > "$out.meta"
