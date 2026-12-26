#!/usr/bin/env bash
# Only called by fabric.py with an inherited AF_UNIX socket.
set -euo pipefail
d=$(realpath "${1:?output directory}")
node=${2:?node}
fd=${3:?socket}
[[ $node =~ ^[123]$ && $fd =~ ^[0-9]+$ ]]
cd "$d"
umask 077
ram=$d/node$node.ram
set -C
: >"$ram"
truncate -s 512M "$ram"
exec qemu-system-x86_64 -nodefaults -no-reboot -display none -serial stdio \
    -machine pc,accel=tcg,memory-backend=dram -cpu max -m 512 -smp 1 \
    -netdev socket,id=nic,fd="$fd" -device virtio-net-pci,netdev=nic,mac="02:87:01:00:00:0$node" \
    -object memory-backend-file,id=dram,mem-path="$ram",size=512M,share=on \
    -kernel linux/arch/x86/boot/bzImage -initrd initrd \
    -append "console=ttyS0,115200 panic=1 hugepagesz=2M hugepages=8 loglevel=5 RNIC=$node"
