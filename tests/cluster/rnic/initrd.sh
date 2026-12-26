#!/usr/bin/env bash
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=$(realpath -m "${1:?output directory}")
mkdir -p "$out"
d=$(mktemp -d "$out/stage.XXXXXXXX")
mkdir -p "$d"/{etc/libibverbs.d,bin,lib64,usr/lib/libibverbs,proc,sys,dev,run,tmp,root}
mkdir "$d/var"
ln -s /run "$d/var/run"
gcc -std=gnu11 -Wall -Wextra -Werror -O2 -pthread "$here/nic.c" -o "$d/bin/nic" -lrdmacm -libverbs
install -m755 "$here/init" "$d/init"
for exe in sh mount ip rdma uname ls cat; do
    cp -L "$(command -v "$exe")" "$d/bin/$exe"
done
cp /etc/libibverbs.d/rxe.driver "$d/etc/libibverbs.d/"
cp -L /usr/lib/libibverbs/librxe-*.so "$d/usr/lib/libibverbs/"
while read -r so; do
    mkdir -p "$d$(dirname "$so")"
    cp -L "$so" "$d$so"
done < <(LC_ALL=C ldd "$d"/bin/* "$d"/usr/lib/libibverbs/*.so |awk '$2=="=>" && $3~/^\//{print $3} $1~/^\/lib64\//{print $1}' |sort -u)
cd "$d"
find . -print0 | cpio -o --null --owner=0:0 -H newc >"$out/initrd"
