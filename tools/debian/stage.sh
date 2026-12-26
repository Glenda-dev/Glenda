#!/usr/bin/env bash
# Called within one fakeroot session. Only native configuration uses chroot.
set -euo pipefail
umask 022
cd "$1"
mkdir root
for file in debs/*.deb; do
    data=$(ar t "$file" | grep -E '^data\.tar\.(xz|gz|zst)$')
    ar p "$file" "$data" | bsdtar -xpf - --exclude './usr/share/man/*' --exclude './usr/share/locale/*' -C root
done
cd root
mkdir -p root dev proc sys run tmp etc/apt etc/dpkg/dpkg.cfg.d etc/network \
    var/lib/dpkg/{info,updates,parts,triggers} var/lib/apt/lists/partial var/cache/apt/archives/partial
chmod 0700 root
chmod 1777 tmp
touch var/lib/dpkg/{status,available}
cp usr/share/base-passwd/passwd.master etc/passwd
cp usr/share/base-passwd/group.master etc/group
cp usr/share/base-files/profile usr/share/libc-bin/nsswitch.conf etc/
ln -s mawk usr/bin/awk
printf 'path-exclude=/usr/share/locale/*\npath-exclude=/usr/share/man/*\n' >etc/dpkg/dpkg.cfg.d/90small
printf 'glenda\n' >etc/hostname
printf '127.0.0.1 localhost glenda\n::1 localhost\n' >etc/hosts
printf 'nameserver 10.0.2.3\n' >etc/resolv.conf
printf 'deb https://deb.debian.org/debian %s main\n' "$GLENDA_SUITE" >etc/apt/sources.list
touch etc/fstab
if [[ $2 == guest ]]; then
    mkdir -p var/cache/glenda/debs
    cp ../debs/*.deb var/cache/glenda/debs/
    printf '#!/bin/sh\nexit 101\n' >usr/sbin/policy-rc.d
    chmod 755 usr/sbin/policy-rc.d
elif [[ $2 == configured ]]; then
    # Isolate maintainer scripts in a rootless chroot. No host filesystems
    # are mounted. Keep their chown metadata in this same fakeroot session.
    mkdir -p usr/lib/libfakeroot tmp/debs
    cp -L "$3" usr/lib/libfakeroot/libfakeroot.so
    cp ../debs/*.deb tmp/debs/
    touch dev/{null,zero,random,urandom,tty}
    printf '#!/bin/sh\nexit 101\n' >usr/sbin/policy-rc.d
    chmod 755 usr/sbin/policy-rc.d
    chroot . /bin/sh -ec '
        export HOME=/root PATH=/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C DEBIAN_FRONTEND=noninteractive
        # As in debootstrap, all essential binaries are already extracted.
        # Allow cyclic pre-dependencies only in this initial unpack.
        dpkg --force-confold --force-depends --unpack /tmp/debs/*.deb
        dpkg --force-confold --configure -a
        dpkg --audit >/tmp/audit
        test ! -s /tmp/audit
        apt-get check
    '
    unlink usr/lib/libfakeroot/libfakeroot.so
    unlink usr/sbin/policy-rc.d

    for dev in dev/{null,zero,random,urandom,tty}; do unlink "$dev"; done
fi
if [[ $2 != unpacked ]]; then
    install -Dm644 ../hello.deb var/cache/glenda/hello.deb
    test -x usr/sbin/cron
    test -x usr/sbin/dropbear
    test -x usr/bin/dropbearkey
fi
# Use the distribution runlevels and a single serial getty. Keep accounts locked.
sed '/^[1-6]:/d' usr/share/sysvinit/inittab >etc/inittab
printf '\nT0:23:respawn:/sbin/getty -L ttyS0 115200 vt100\n' >>etc/inittab
printf 'auto lo\niface lo inet loopback\n' >etc/network/interfaces
tar --numeric-owner --exclude='./tmp/*' -cf ../root.tar .
