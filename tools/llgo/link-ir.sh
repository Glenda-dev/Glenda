#!/usr/bin/env bash
# The pinned LLGo "ir" command writes one LLVM module per Go package.
# Consume only reachable definitions from dependencies. Keep single-package
# output byte-identical. All inputs must describe the same target.
set -euo pipefail
export LC_ALL=C
[[ $# == 1 && -s $1 ]]
ir=$1
if [[ $(grep -c '^; === Package: .* ===$' "$ir") == 1 ]]; then exit 0; fi
work=$(mktemp -d -- "$ir.packages.XXXXXX")
trap 'rm -rf -- "$work"' EXIT
DIR=$work awk '
/^; === Package: .* ===$/ {
    if (k && (triples != 1 || layouts != 1)) exit 1
    if (k) close(output)
    output = ENVIRON["DIR"] "/" sprintf("%06d.ll", ++k)
    triples = layouts = 0
}
!k {exit 1}
/^target triple = / {
    if (k == 1) triple = $0
    if (++triples != 1 || triple != $0) exit 1
}
/^target datalayout = / {
    if (k == 1) layout = $0
    if (++layouts != 1 || layout != $0) exit 1
}
{print > output}
END {if (k < 2 || triples != 1 || layouts != 1) exit 1}
' "$ir"
llvm-link --only-needed -S "$work"/*.ll -o "$work/linked.ll"
mv -- "$work/linked.ll" "$ir"
