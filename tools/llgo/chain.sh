#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../.."
arch=$1 role=$2
out=$(realpath -m "$3")
[[ $role =~ ^[0-3]$ && $out == "$PWD/target/go-chain-diagnostic/$arch/go-chain-"[a-d] ]]
case "$arch" in
    x86_64) flags=(-mno-red-zone -mgeneral-regs-only) ;;
    aarch64) flags=(-mgeneral-regs-only) ;;
    riscv64) flags=(-march=rv64imac -mabi=lp64) ;;
    *) exit 2 ;;
esac
export GOWORK=off GOPROXY=off GOSUMDB=off GOTOOLCHAIN=local LC_ALL=C
# The closed-world Step review covers these tools only. Other LLGo
# modules and the ordinary product have no dependency on this revision.
for tool in clang ld.lld llvm-objdump llvm-readelf llvm-strip; do
    version=$("$tool" --version)
    [[ $version =~ (^|[[:space:]])23\.1\.7([[:space:]]|$) ]] || {
        echo "unreviewed Step tool: $tool" >&2
        exit 1
    }
done
rev=$GLENDA_LLGO_REV
[[ $rev =~ ^[0-9a-f]{40}$ ]]
triple=$arch-unknown-none-elf
tools/llgo/ir.sh "target/host/llgo/llgo.$rev" -cache-dir "$out/../cache" -O2 -gc precise -coro stackless \
    -triple "$triple" -o "$out/entry.ll" "./${out#"$PWD"/}/src"
cc=(clang --target="$triple" "${flags[@]}" -O2 -fPIC -ffreestanding -ffunction-sections -fdata-sections -fstack-size-section)
python3 -B tools/llgo/check_chain.py "$out" "$role" ir
"${cc[@]}" -Wno-override-module -c "$out/checked.ll" -o "$out/entry.o"
"${cc[@]}" -DROLE="$role" -Wall -Wextra -Werror -c tools/llgo/testdata/chain/gate.c -o "$out/gate.o"
ld.lld -shared -z defs -z noexecstack -z max-page-size=4096 --gc-sections \
    --entry=glenda_entry --version-script=tools/llgo/exports.map -o "$out/audit.elf" "$out/entry.o" "$out/gate.o"
[[ $(llvm-nm -D --format=just-symbols "$out/audit.elf") == glenda_entry ]]
llvm-readelf --stack-sizes "$out/audit.elf" >"$out/stack.txt"
python3 -B tools/llgo/check_chain.py "$out" "$role" stack
(cd "$out" && llvm-objdump --disassemble --no-show-raw-insn audit.elf >disassembly.txt)
llvm-strip --strip-sections -o "$out/module.elf" "$out/audit.elf"
printf 'review=1 llgo=%s llvm=23.1.7\n' "$rev" > "$out/review.txt"
