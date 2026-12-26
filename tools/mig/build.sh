#!/usr/bin/env bash
# Build Apple's MIG generator with a small, host-only Linux C ABI adapter.
set -euo pipefail
source_dir=$(realpath "${1:?usage: build.sh BOOTSTRAP_CMDS OUTPUT}")
output=$(realpath -m "${2:?output directory}")
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
mkdir -p "$output"/{bin,libexec} "$work/mach"
cd "$work"
for h in boolean kern_return message ndr std_types; do
    printf '#include "host.h"\n' >"mach/$h.h"
done
src=$source_dir/migcom.tproj
bison -y -d "$src/parser.y"
flex "$src/lexxer.l"
clang -std=gnu11 -DMIG_VERSION='"bootstrap_cmds-c71d2d72"' -D_GNU_SOURCE -D__private_extern__= -O2 -I"$here" -I. -I"$src" \
    "$src"/{error,global,header,mig,routine,server,statement,string,type,user,utils}.c \
    lex.yy.c y.tab.c -o "$output/libexec/migcom"
install -m755 "$src/mig.sh" "$output/bin/mig"
sed -i "s|/usr/bin/arch|uname -m|" "$output/bin/mig"
ln -sfn ../libexec/migcom "$output/bin/migcom"
ln -sfn "$(command -v clang)" "$output/bin/cc"
"$output/bin/mig" -version
