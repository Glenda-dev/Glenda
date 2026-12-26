#!/usr/bin/env bash
# Ordinary role-0 profile. There is no fallback to a resident or boot leaf.
set -euo pipefail
cd "$(dirname "$0")/../../.."
isa=$1
out=$(realpath -m "$2")
[[ $out == "$PWD/target/"* ]]
abi=$(realpath "$3")
mode=$4
[[ $mode == kernel || $mode == user ]]
package=services/virtualization/chimera/manager
defines=("-D$mode")
if [[ ${5-} == partition && $mode == kernel ]]; then
    package=services/executive/partition/view
    defines+=(-Dprovider)
elif [[ $# != 4 ]]; then exit 2; fi
mkdir -p "$(dirname "$out")"
case $isa in
    x86_64) flags=(-fPIC -mno-red-zone -mgeneral-regs-only) ;;
    aarch64) flags=(-fPIC -mgeneral-regs-only -ffixed-x18) ;;
    loongarch64) flags=(-mno-relax -mcmodel=normal -fno-pic -mabi=lp64s -msoft-float) ;;
    riscv64) flags=(-mno-relax -fPIC -march=rv64imac -mabi=lp64) ;;
    *) exit 2 ;;
esac
export GOWORK=off GOPROXY=off GOSUMDB=off GOTOOLCHAIN=local LC_ALL=C
host=target/host/llgo
rev=${GLENDA_LLGO_REV-$(cat "$host/revision")}
[[ $rev =~ ^[a-f0-9]{40}$ ]]
llgo=$host/llgo.$rev
triple=$isa-unknown-none-elf
base=tools/llgo/chimera
tools/llgo/ir.sh "$llgo" -cache-dir "$host/cache/$rev/$isa" -O2 -gc precise -coro stackless \
    -tags glendaguest -triple "$triple" -o "$out.ll" "./$package"
grep -Fxq "target triple = \"$triple\"" "$out.ll"
grep -Eq '^define i64 @glenda_entry\(i64 %[^,]+, i64 %[^)]+\)' "$out.ll"
# Lower switches in LLVM IR. No jump-table RELA may reach the private runtime.
sed -E 's/^(attributes #[0-9]+ = \{)/\1 "no-jump-tables"="true"/' "$out.ll" > "$out.scalar.ll"
cc=(clang --target="$triple" "${flags[@]}" -ffreestanding -mllvm -min-jump-table-entries=65536 -fno-stack-protector -fno-asynchronous-unwind-tables -fno-unwind-tables -ffunction-sections -fdata-sections -O2 -c)
"${cc[@]}" "$out.scalar.ll" -o "$out.go.o"
"${cc[@]}" "${defines[@]}" "$base/adapter.c" -o "$out.c.o"
python3 "$base/metadata.py" reserve "$out" "$abi" "$mode" "$rev" "$triple" "$llgo"
"${cc[@]}" "$out.S" -o "$out.meta.o"
args=(-u glenda_boot -u glenda_meta -u glenda_note -u glenda_start)
if [[ $mode == kernel ]]; then
    args+=(-r --force-group-allocation -u work -u prepare -u activate -u quiesce -u drain -u finish)
else
    args+=(-shared -Bsymbolic --no-dynamic-linker --entry=glenda_boot -u glenda_table -z max-page-size=16384
           --no-undefined --build-id=none -T "$base/user.ld")
fi
ld.lld --gc-sections "${args[@]}" -o "$out" "$out.go.o" "$out.c.o" "$out.meta.o"
# RISC-V LLGo may materialize names in a mergeable constant pool.
# This profile never merges data after link. Preserve its ordinary R bytes.
if [[ $isa == riscv64 && $package == services/executive/partition/view ]]; then
    llvm-objcopy --set-section-flags .rodata.cst8=alloc,readonly,data,contents "$out"
fi
[[ -z $(llvm-nm -u "$out") ]]
python3 "$base/metadata.py" seal "$out" "$abi" "$mode" "$rev" "$triple" "$llgo"
llvm-readelf -hlSWrs "$out" >"$out.audit"
