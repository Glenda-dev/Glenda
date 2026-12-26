#!/usr/bin/env bash
# Ninja passes a prerequisite from this invocation. Standalone builds
# always compile a private object, even if an old shared object exists.
leaf_object() {
    local isa=$1 variant=$2 module=$3 shared=$4
    local expected="${module%/*}/leaf-$isa-$variant.o"
    if [[ -n $shared ]]; then
        [[ $(realpath -ms "$shared") == "$expected" && -s $expected && ! -L $expected ]] || return 1
        printf '%s\n' "$expected"
    else
        compile_leaf "$isa" "$variant" "$module.rt.o" || return 1
        printf '%s\n' "$module.rt.o"
    fi
}

compile_leaf() (
    local isa=$1 variant=$2 out=$3 model=small rust tmp
    local -a features=()
    case $isa in
        x86_64) rust=x86_64-unknown-none; features+=(-Cno-redzone=yes) ;;
        aarch64) rust=aarch64-unknown-none-softfloat ;;
        loongarch64) rust=loongarch64-unknown-none-softfloat ;;
        riscv64) rust=riscv64imac-unknown-none-elf; model=medium ;;
        *) exit 2 ;;
    esac
    case $variant in
        normal) ;;
        crc32c) [[ $isa == aarch64 || $isa == x86_64 ]] || exit 2; features+=(--cfg glenda_crc32c) ;;
        *) exit 2 ;;
    esac
    tmp=$(mktemp "$out.XXXXXXXX") || exit 1
    trap 'rm -f "$tmp"' EXIT
    rustc --edition 2024 --crate-name glenda_leaf_rt --crate-type lib --emit=obj --target "$rust" \
        -Cpanic=abort -Copt-level=2 -Crelocation-model=pic -Ccode-model="$model" \
        "${features[@]}" runtime/go/leaf.rs -o "$tmp" || exit 1
    [[ -s $tmp ]] && mv -fT "$tmp" "$out"
)

if [[ ${BASH_SOURCE[0]} == "$0" ]]; then
    set -euo pipefail
    cd "$(dirname "$0")/../.."
    [[ $# == 3 ]]
    out=$(realpath -ms "$3")
    [[ $out == "$PWD/target/"*"/leaf-$1-$2.o" ]]
    mkdir -p "${out%/*}"
    [[ $(realpath -e "${out%/*}") == "${out%/*}" ]]
    compile_leaf "$1" "$2" "$out"
fi
