#!/usr/bin/env bash
# Linux runs only the three independent Soft-RoCE NICs inside QEMU.
set -euo pipefail
src=$(realpath "${1:?linux 6.18 source directory}")
out=$(realpath -m "${2:?output directory}")
mkdir -p "$out"
export LC_ALL=C KBUILD_BUILD_TIMESTAMP='2025-11-30 00:00:00 UTC'
export KBUILD_BUILD_USER=glenda KBUILD_BUILD_HOST=rnic KBUILD_BUILD_VERSION=1
build=(make -s -C "$src" ARCH=x86_64 O="$out")
"${build[@]}" tinyconfig
opts=()
for opt in 64BIT PRINTK BLK_DEV_INITRD RD_GZIP BINFMT_ELF BINFMT_SCRIPT MULTIUSER \
    PCI PCI_DIRECT DEVTMPFS PROC_FS PROC_PAGE_MONITOR SYSFS TMPFS SHMEM \
    HUGETLBFS HUGETLB_PAGE FUTEX POSIX_TIMERS EPOLL EVENTFD SIGNALFD TIMERFD \
    TTY SERIAL_8250 SERIAL_8250_CONSOLE NET UNIX PACKET INET IPV6 NETDEVICES \
    NET_CORE VETH VIRTIO_MENU VIRTIO_PCI VIRTIO_NET BRIDGE NAMESPACES NET_NS INFINIBAND INFINIBAND_USER_ACCESS \
    INFINIBAND_ADDR_TRANS RDMA_RXE FILE_LOCKING SYSCTL PROC_SYSCTL \
    ADVISE_SYSCALLS MEMBARRIER KALLSYMS HIGH_RES_TIMERS NO_HZ_IDLE ACPI \
    X86_LOCAL_APIC X86_IO_APIC; do
    opts+=(-e "$opt")
done
"$src/scripts/config" --file "$out/.config" "${opts[@]}" -d RANDOMIZE_BASE
"${build[@]}" olddefconfig
for opt in HUGETLBFS PROC_PAGE_MONITOR NET_NS BRIDGE VETH VIRTIO_NET RDMA_RXE INFINIBAND_USER_ACCESS INFINIBAND_ADDR_TRANS;do
    grep -Fx "CONFIG_$opt=y" "$out/.config" || { echo "missing $opt"; exit 1; }
done
"${build[@]}" -j"${GLENDA_BUILD_JOBS:-12}" bzImage
sha256sum "$out/arch/x86/boot/bzImage"
