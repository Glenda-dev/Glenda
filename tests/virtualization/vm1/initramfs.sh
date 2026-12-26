#!/usr/bin/env bash
# Generate a minimal reproducible Linux newc archive, without root privileges.
set -euo pipefail
: "${1:?usage: initramfs.sh OUTPUT}"
out=$(realpath -m "$1")
mkdir -p "$(dirname "$out")"
work=$(mktemp -d)
trap 'rm -rf -- "$work"' EXIT
options=()
if [[ $# -gt 1 ]]; then
    if [[ $# != 2 || ! $2 =~ ^([1-9][0-9]{0,2}|1000)$ ]]; then
        echo "expected 1..1000 samples" >&2
        exit 2
    fi
    options+=("-DIO_SAMPLES=$2")
fi
clang "${options[@]}" --target=aarch64-linux-gnu -fuse-ld=lld -nostdlib -ffreestanding -Os -static \
    -fno-stack-protector -Wl,--build-id=none -o "$work/init" "$(dirname "$0")/init.c"
cd "$work"
chmod 755 init
touch -d @0 init
printf 'init\n' | cpio --quiet --owner=0:0 --reproducible -o -H newc >init.cpio
mv init.cpio "$out"
