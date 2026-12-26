#!/bin/sh
set -eu
set -o pipefail
export LC_ALL=C
cd /root
arch=$(uname -m)
samples="dynamic static direct"
if test "$arch" != loongarch64; then samples="$samples tiny"; fi
case "$1" in
install)
    apk verify /opt/apk/*/*/APKINDEX.tar.gz /opt/apk/*/*/*.apk
    apk --no-progress --no-network --no-cache --repositories-file /dev/null \
        -X /opt/apk/main -X /opt/apk/community add $(cat /opt/apk/packages.txt)
    apk info -e $(cut -d= -f1 /opt/apk/packages.txt)
    echo PASS-install
    ;;
build)
    mkdir sample
    cd sample
    cat > add.c <<'C'
int answer(int x) { return x + 2; }
C
    cat > main.c <<'C'
#include <stdio.h>
extern int answer(int);
extern const char title[];
int main(void) {
    printf("%s %d\n", title, answer(40));
    return answer(40) != 42;
}
C
    cat > tag.s <<'ASM'
.section .rodata
.global title
title: .asciz "Alpine-link"
.section .note.GNU-stack,""
ASM
    gcc -g -O0 -fPIC -c main.c add.c
    as -o tag.o tag.s
    ld -r -o both.o add.o tag.o
    ar rcD libanswer.a both.o
    ranlib -D libanswer.a
    test "$(ar t libanswer.a)" = both.o
    ar p libanswer.a both.o > extracted
    cmp both.o extracted
    gcc -pie -o dynamic main.o libanswer.a
    gcc -static -o static main.o libanswer.a
    ld.bfd -o direct -dynamic-linker "/lib/ld-musl-$(uname -m).so.1" \
        /usr/lib/crt1.o /usr/lib/crti.o main.o libanswer.a -lc /usr/lib/crtn.o
    if test "$arch" = loongarch64; then
        echo unavailable-tcc
    else
        tcc -c add.c -o tiny.o
        gcc -pie -o tiny main.o tiny.o tag.o
    fi
    for sample in $samples; do
        result=$(./"$sample")
        test "$result" = 'Alpine-link 42'
        echo "linked-$sample"
    done
    echo PASS-build
    ;;
inspect)
    cd sample
    readelf -h dynamic | grep 'ELF64'
    readelf -l dynamic | grep "ld-musl-$(uname -m).so.1"
    readelf -l static > program-headers
    if grep -q INTERP program-headers; then exit 1; fi
    nm -g --defined-only dynamic > symbols
    address=$(awk '$3=="answer" {print $1}' symbols)
    test -n "$address"
    addr2line -f -e dynamic "$address" > lines
    grep -x answer lines
    grep -E 'add.c:1($| )' lines
    objdump -d dynamic > disasm
    grep '<answer>:' disasm
    objcopy --only-keep-debug dynamic detached.debug
    objdump -h detached.debug | grep -F .debug_info
    strip -o stripped dynamic
    objcopy --add-gnu-debuglink=detached.debug stripped with-debuglink
    readelf -S with-debuglink | grep '.gnu_debuglink'
    result=$(./with-debuglink)
    test "$result" = 'Alpine-link 42'
    file dynamic | grep 'dynamically linked'
    readelf -d static > static.dynamic
    if grep -q NEEDED static.dynamic; then exit 1; fi
    file static > static.desc
    cat static.desc
    grep -E 'statically linked|static-pie linked' static.desc
    file stripped > stripped.desc
    cat stripped.desc
    grep ', stripped' stripped.desc
    size dynamic > size.out
    awk 'NR==2 && $1>0 && $2>0 && $4==$1+$2+$3 {ok=1} END {exit !ok}' size.out
    strings -a dynamic | grep -x Alpine-link
    test "$(c++filt _Z6answeri)" = 'answer(int)'
    cp dynamic edited
    elfedit --output-osabi FreeBSD edited
    readelf -h edited | grep FreeBSD
    echo PASS-inspect
    ;;
profile)
    cd sample
    # The profile is a deterministic little-endian gmon call arc, not timing data.
    cat > trace.c <<'C'
#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
int main(int argc, char **argv) {
    unsigned char h[21] = {'g','m','o','n',1};
    uint64_t from=strtoull(argv[1],0,16), to=strtoull(argv[2],0,16);
    uint32_t calls=7;
    h[20]=1;
    return !(argc==3 && fwrite(h,21,1,stdout) && fwrite(&from,8,1,stdout)
        && fwrite(&to,8,1,stdout) && fwrite(&calls,4,1,stdout));
}
C
    gcc trace.c -o trace
    ./trace "$(awk '$3=="main" {print $1}' symbols)" "$(awk '$3=="answer" {print $1}' symbols)" >gmon.out
    gprof -q dynamic gmon.out > profile
    grep -E '7.*answer' profile
    if test "$arch" = riscv64 || test "$arch" = loongarch64; then
        echo unavailable-dwp
    else
        gcc -gdwarf-4 -gsplit-dwarf -c add.c -o split.o
        dwp split.dwo -o bundle.dwp
        readelf -SW bundle.dwp | grep '.debug_info.dwo'
    fi
    echo PASS-profile
    ;;
tools)
    cd sample
    for name in sort uniq sha256sum cp ln head tail cut stat; do
        "$name" --version | grep 'GNU coreutils'
    done
    for name in diff cmp find xargs grep sed tar; do "$name" --version | grep GNU; done
    mkdir tree restored
    printf 'z:3\na:1\na:1\nb:2\n' > 'tree/in put'
    sort 'tree/in put' | uniq | sed -E 's/^(.):([0-9])$/\2=\1/' > tree/actual
    printf '1=a\n2=b\n3=z\n' > expected
    diff -u expected tree/actual
    grep -E '^[12]=' tree/actual | cut -d= -f2 | tr -d '\n' > keys
    test "$(cat keys)" = ab
    ln tree/actual tree/alias
    ln -s actual tree/link
    find tree -type f -print0 | sort -z | xargs -0 sha256sum > sums
    test "$(wc -l < sums)" -eq 3
    tar -cf sample.tar tree
    tar -C restored -xf sample.tar
    (cd restored && sha256sum -c ../sums)
    test "$(stat -c %i restored/tree/actual)" = "$(stat -c %i restored/tree/alias)"
    test "$(readlink restored/tree/link)" = actual
    diff -r tree restored/tree
    echo PASS-tools
    ;;
negative)
    cd sample
    reject() {
        wanted=$1; shift
        rc=0
        "$@" >negative.out 2>&1 || rc=$?
        test "$rc" = "$wanted"
        test -s negative.out
        echo "rejected-$1-$rc"
    }
    echo '.invalid_opcode' > bad.s
    reject 1 as -o bad.o bad.s
    reject 1 ld -o broken main.o
    reject 1 readelf -h bad.s
    reject 1 ar t bad.s
    reject 1 objdump -d bad.s
    reject 1 diff bad.s add.c
    reject 2 grep '[' add.c
    reject 2 tar -tf bad.s
    echo PASS-negative
    ;;
reboot)
    cd sample
    for sample in $samples with-debuglink; do
        result=$(./"$sample")
        test "$result" = 'Alpine-link 42'
    done
    sha256sum -c sums
    echo PASS-reboot
    ;;
*) exit 2 ;;
esac
