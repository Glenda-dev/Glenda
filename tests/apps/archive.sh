#!/bin/sh
set -eu
cd /root
export LC_ALL=C
case "$1" in
create)
    mkdir -p sample/empty
    mv payload sample/data.bin
    chmod 640 sample/data.bin
    ln sample/data.bin sample/alias
    ln -s data.bin sample/current
    printf 'Glenda archive\n' >"sample/说明 file.txt"
    tar --version | grep 'GNU tar'
    tar --format=gnu --mtime=@1700000000 --numeric-owner --owner=0 --group=0 \
        --no-recursion -cf input.tar sample/data.bin sample/alias sample/current "sample/说明 file.txt" sample/empty
    echo archive-created
    ;;
restore)
    test ! -e sample
    pigz -t copy.tar.gz
    pigz -dc copy.tar.gz >recovered.tar
    tar -xf recovered.tar
    test -d sample/empty && test -z "$(ls -A sample/empty)"
    test "$(readlink sample/current)" = data.bin
    test "$(stat -c %i sample/data.bin)" = "$(stat -c %i sample/alias)"
    test "$(stat -c %h sample/data.bin)" = 2
    test "$(stat -c %a sample/data.bin)" = 640
    test "$(stat -c %Y sample/data.bin)" = 1700000000
    test "$(cat "sample/说明 file.txt")" = 'Glenda archive'
    cmp sample/data.bin sample/current
    sha256sum sample/data.bin
    echo archive-restored
    ;;
*) exit 2 ;;
esac
