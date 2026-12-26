#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/../../.."
isa=$1
out=$(realpath -m "$2")
[[ $out == "$PWD/target/"* ]]
mkdir -p "$(dirname "$out")"
case $3 in
    execution) package=services/executive/execution; role=1 ;;
    memory) package=services/executive/memory/guest; role=2 ;;
    *) exit 2 ;;
esac
case $isa in
    x86_64) flags=(-fPIC -mno-red-zone -mgeneral-regs-only) ;;
    aarch64) flags=(-fPIC -mgeneral-regs-only) ;;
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
tools/llgo/ir.sh "$llgo" -cache-dir "$host/cache/$rev/$isa" -O2 -gc precise -coro stackless \
    -tags glendaguest -triple "$triple" -o "$out.ll" "./$package"
grep -Fxq "target triple = \"$triple\"" "$out.ll"
grep -Eq '^target datalayout = "e-.*i64:64.*S128' "$out.ll"
grep -Eq '^define i64 @glenda_entry\(i64 %[^,]+, i64 %[^)]+\)' "$out.ll"
base=tools/llgo/rescue
cc=(clang --target="$triple" "${flags[@]}" -ffreestanding -fno-stack-protector -ffunction-sections -fdata-sections -O2 -c)
"${cc[@]}" "$out.ll" -o "$out.go.o"
extras=()
if [[ ${5-} == workers ]]; then
    [[ $role == 1 ]]
    export GLENDA_WORKERS=yes
    tools/llgo/ir.sh "$llgo" -cache-dir "$host/cache/$rev/$isa" -O2 -gc precise -coro stackless \
        -tags glendaguest,glendaworkers -triple "$triple" -o "$out.workers.ll" "./$package/hosted"
    grep -Eq '^define i64 @glenda_workers\(i64 %[^)]+\)' "$out.workers.ll"
    sed -E 's/^(attributes #[0-9]+ = \{)/\1 "no-jump-tables"="true"/' "$out.workers.ll" > "$out.scalar.ll"
    "${cc[@]}" "$out.scalar.ll" -o "$out.workers.o"
    extras+=("$out.workers.o")
    cc+=(-DWORKERS)
else
    unset GLENDA_WORKERS
fi
"${cc[@]}" -DROLE=$role "$base/adapter.c" -o "$out.c.o"
python3 "$base/metadata.py" reserve "$out" "$4" "$3" "$role" "$rev" "$triple" "$llgo"
"${cc[@]}" "$out.S" -o "$out.meta.o"
ld.lld -r --force-group-allocation --gc-sections -u glenda_boot -u glenda_meta -u glenda_note \
    -u work -u prepare -u activate -u quiesce -u drain -u finish \
    -o "$out" "$out.go.o" "$out.c.o" "$out.meta.o" "${extras[@]}"
[[ -z $(llvm-nm -u "$out") ]]
python3 "$base/metadata.py" seal "$out" "$4" "$3" "$role" "$rev" "$triple" "$llgo"
llvm-readelf -hSWrs "$out" >"$out.audit"
