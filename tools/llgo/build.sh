#!/usr/bin/env bash
# Compile a resident, allocation-free leaf. Never resolve a branch from a target job.
set -euo pipefail
cd "$(dirname "$0")/../.."
if [[ $# -lt 2 || $# -gt 4 ]]; then
    echo 'usage: build.sh aarch64|riscv64|x86_64|loongarch64 target/path.elf [services/.../guest [leaf.o]|--offline]' >&2
    exit 2
fi
case $1 in
    x86_64) rust=x86_64-unknown-none; flags=(-mno-red-zone -mgeneral-regs-only); machine="Advanced Micro Devices X86-64" ;;
    aarch64) rust=aarch64-unknown-none-softfloat; flags=(-mgeneral-regs-only); machine=AArch64 ;;
    loongarch64) rust=loongarch64-unknown-none-softfloat; flags=(-mabi=lp64s -msoft-float); machine=LoongArch ;;
    riscv64) rust=riscv64imac-unknown-none-elf; flags=(-march=rv64imac -mabi=lp64); machine=RISC-V ;;
    *) exit 2 ;;
esac
out=$(realpath -m "$2")
[[ $out == "$PWD/target/"* ]]
mkdir -p "$(dirname "$out")"
export GOWORK=off GOPROXY=off GOSUMDB=off GOTOOLCHAIN=local LC_ALL=C
host=target/host/llgo
rev=${GLENDA_LLGO_REV-$(cat "$host/revision")}
[[ $rev =~ ^[a-f0-9]{40}$ ]]
llgo=$host/llgo.$rev
triple=$1-unknown-none-elf
package=services/executive/execution
extra=()
tags=glendaguest
source tools/llgo/leaf.sh
variant=normal
[[ $# != 4 || ( $3 != --offline && -n $4 ) ]]
if [[ ${3:---offline} != --offline ]]; then
    [[ $3 =~ ^services/[a-z0-9_-]+/[a-z0-9_-]+/guest$ ]]
    package=$3
    if [[ ( $1 == aarch64 || $1 == x86_64 ) && ( $package == services/fs/ext4/guest || $package == services/storage/storage/guest ) ]]; then
        tags+=,glenda_crc32c
        if [[ $1 == x86_64 ]]; then tags+=,glenda_crc32c_snapshots; fi
        variant=crc32c
    fi
    runtime=$(leaf_object "$1" "$variant" "$out" "${4-}")
    libs=("$(rustc --print target-libdir --target "$rust")"/libcompiler_builtins-*.rlib)
    [[ ${#libs[@]} -eq 1 && -s ${libs[0]} ]] || { echo "missing or ambiguous $rust builtins" >&2; exit 1; }
    extra+=("$runtime" "${libs[0]}" --version-script=tools/llgo/exports.map)
fi
tools/llgo/ir.sh "$llgo" -cache-dir "$host/cache/$rev/$1" -O2 -gc precise -coro stackless \
    -tags "$tags" -triple "$triple" -o "$out.ll" "./$package"
tools/llgo/link-ir.sh "$out.ll"
grep -Fxq "target triple = \"$triple\"" "$out.ll"
grep -Eq '^target datalayout = "e-.*i64:64.*S128' "$out.ll"
grep -Eq '^define i64 @glenda_entry\(i64 %[^,]+, i64 %[^)]+\)' "$out.ll"
clang --target="$triple" "${flags[@]}" -fPIC -ffreestanding -ffunction-sections \
    -fdata-sections -O2 -c "$out.ll" -o "$out.o"
ld.lld -shared -z defs -z noexecstack -z max-page-size=4096 --gc-sections \
    --entry=glenda_entry -o "$out" "$out.o" "${extra[@]}"
llvm-readelf -hlrd "$out" > "$out.audit"
grep -Eq "Machine: +$machine" "$out.audit"
grep -Eq 'Type: +DYN' "$out.audit"
grep -Fq "UNIX - System V" "$out.audit"
if [[ $package == services/executive/execution ]]; then
    grep -Fq 'There are no relocations' "$out.audit"
fi
if grep -Eq 'NEEDED|TEXTREL|INTERP| TLS |RWE' "$out.audit"; then exit 1; fi
[[ $(llvm-nm -D --format=just-symbols "$out") == glenda_entry ]]
{
    printf 'llgo=%s\npatches=none\ntriple=%s\ncoro=stackless\ngc=precise\n' "$rev" "$triple"
    "$llgo" version
    clang --version | head -1
    ld.lld --version
    cat "$host/$rev.tar.gz.sha256"
    sha256sum "$llgo" "$out"
} > "$out.meta"
