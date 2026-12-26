#!/bin/bash
set -euo pipefail
export LC_ALL=C
cd /opt
case "$1" in
 install)
    sha256sum --check inputs.sha256
    mkdir /run/no-sources
    : >/run/empty.list
    apt-get -y --no-install-recommends -o Dir::Etc::sourcelist=/run/empty.list \
      -o Dir::Etc::sourceparts=/run/no-sources install /opt/*.deb /var/cache/glenda/hello.deb
    echo PASS-install ;;
 packages)
    while read -r name version; do
        test "$(dpkg-query -W -f='${Status} ${Version}' "$name")" = "install ok installed $version"
    done < packages
    dpkg --audit > /run/audit
    test ! -s /run/audit
    for cmd in ar as addr2line ld ld.bfd gprof nm objdump readelf objcopy strip ranlib strings size c++filt elfedit; do
        "$cmd" --version > /run/version
        grep -q 'GNU' /run/version
    done
    test "$(hello)" = 'Hello, world!'
    echo PASS-packages ;;
 inspect)
    mkdir /root/sample
    cd /root/sample
    cp /usr/bin/hello original
    readelf -l original > headers
    grep -F "Requesting program interpreter: $2" headers
    file original | grep 'dynamically linked'
    nm -D original > symbols
    grep __libc_start_main symbols
    objdump -d original > disassembly
    grep 'Disassembly of section .text:' disassembly
    strings original > strings.txt
    grep -F 'Hello, world!' strings.txt
    size original > sizes
    awk 'NR==2 && $1>0 && $2>0 && $4==$1+$2+$3{ok=1} END {exit !ok}' sizes
    test "$(c++filt _Z6answeri)" = 'answer(int)'
    test "$(addr2line -e original 0)" = '??:0'
    echo PASS-inspect ;;
 write)
    cd /root/sample
    printf 'Glenda-binutils\n' > marker
    objcopy --add-section .glenda=marker original decorated
    objcopy --dump-section .glenda=recovered decorated
    cmp marker recovered
    strip --strip-all -o stripped decorated
    cp original edited
    elfedit --output-osabi FreeBSD edited
    readelf -h edited | grep FreeBSD
    ld -r -b binary -o marker.o marker
    nm marker.o | grep _binary_marker_start
    ar rcsD sample.a marker.o
    ranlib -D sample.a
    test "$(ar t sample.a)" = marker.o
    ar p sample.a marker.o | cmp - marker.o
    for f in original decorated stripped; do test "$(./$f)" = 'Hello, world!'; done
    sha256sum original decorated stripped edited marker.o sample.a > hashes
    echo PASS-write ;;
 negative)
    cd /root/sample
    reject() {
        wanted=$1; shift
        rc=0
        "$@" >negative.out 2>&1 || rc=$?
        test "$rc" = "$wanted"
        test -s negative.out
    }
    reject 1 readelf -h marker
    reject 1 objdump -d marker
    reject 1 ar t marker
    reject 1 diff marker strings.txt
    reject 2 grep '[' marker
    reject 2 tar -tf marker
    echo PASS-negative ;;
 reboot)
    cd /root/sample
    sha256sum -c hashes
    sha256sum -c sums
    for f in original decorated stripped; do test "$(./$f)" = 'Hello, world!'; done
    ar p sample.a marker.o | cmp - marker.o
    echo PASS-reboot ;;
 *) exit 2 ;;
esac
