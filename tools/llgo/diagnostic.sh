#!/usr/bin/env bash
# Produce a standalone diagnostic slice. No service package imports this code.
set -euo pipefail
cd "$(dirname "$0")/../.."
arch=$1
dir=$(realpath -m "$2")
[[ $dir == "$PWD/target/go-diagnostic/$arch" ]]
mkdir -p "$dir"
case "$arch" in
    x86_64) flags=(-mno-red-zone -mgeneral-regs-only) ;;
    aarch64) flags=(-mgeneral-regs-only) ;;
    riscv64) flags=(-march=rv64imac -mabi=lp64) ;;
    *) exit 2 ;;
esac
export GOWORK=off GOPROXY=off GOSUMDB=off GOTOOLCHAIN=local LC_ALL=C
rev=$GLENDA_LLGO_REV
[[ $rev =~ ^[0-9a-f]{40}$ ]]
llgo=target/host/llgo/llgo.$rev
triple=$arch-unknown-none-elf
"$llgo" ir -cache-dir "$dir/cache" -O2 -gc precise -coro stackless -triple "$triple" \
    -o "$dir/probe.ll" ./tools/llgo/testdata
audit=(python3 -B tools/llgo/check_frame.py "$dir/probe.ll" --arch "$arch")
python3 -B tools/llgo/test_frame.py "$dir/probe.ll"
"${audit[@]}" --retain "$dir/checked.ll"
cc=(clang --target="$triple" "${flags[@]}" -fPIC -O2 -ffreestanding -ffunction-sections -fdata-sections)
"${cc[@]}" -c "$dir/checked.ll" -o "$dir/receive.o"
"${audit[@]}" --object "$dir/receive.o"
llvm-objcopy --globalize-symbol='glenda/tools/llgo/testdata.Receive$resume' "$dir/receive.o" "$dir/entry.o"
"${cc[@]}" -Wall -Wextra -Werror -c tools/llgo/testdata/diagnostic.c -o "$dir/gate.o"
ld.lld -shared -z defs -z noexecstack -z max-page-size=4096 --gc-sections \
    --entry=glenda_entry --version-script=tools/llgo/exports.map -o "$dir/module.elf" "$dir/entry.o" "$dir/gate.o"
"${audit[@]}" --linked "$dir/module.elf"
[[ $(llvm-nm -D --format=just-symbols "$dir/module.elf") == glenda_entry ]]
llvm-readelf -hlrd "$dir/module.elf" >"$dir/module.audit"
{
    printf 'llgo=%s\ntriple=%s\ncoro=stackless\ngc=precise\n' "$rev" "$triple"
    "$llgo" version
    clang --version | head -1
    ld.lld --version
    sha256sum "$llgo" "$dir/probe.ll" "$dir/checked.ll" "$dir/module.elf"
} >"$dir/module.meta"
