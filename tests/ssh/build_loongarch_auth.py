#!/usr/bin/env python3
"""Build only OpenSSH 10.6p2 sshd-auth with the LoongArch64 Linux audit ID."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tests/alpine/probe"))
from build import sysroot
from prepare_base import REPO, verify_packages
from rootfs import DEFAULT, require, sha
from mirrors import download_url

ARCH = "loongarch64"
# SHA-512 from Alpine aports d482fb5012fb18484a979acbfe68dec5013fbed1/main/openssh/APKBUILD.
SOURCE = "openssh-10.6p2.tar.gz"
SHA512 = ("70696ed12bd1be04f67440415528f1ced1ef68c8ee7836e587395618d0992f3f"
          "d20c9498c44d46ad9f5806b9a73ce256fd6a2807f9c5c02e6496cf06816c749e")
PACKAGES = {
    "libcrypto3-3.5.10-r0.apk": "33645a93bf0536b9d2373b38e0197c17bf4642aff0dd810d5fc5ab9a1479f268",
    "linux-headers-7.2.1-r0.apk": "3efd134acfbef25a551d8c62d1e8a51a61f664b34228be6f9d5c0b6cbca1305f",
    "openssl-dev-3.5.10-r0.apk": "bd17566e1e46ac0a0c80cb9dbc7d273e60a70ed808fd1889523f9229f5fa8f95",
    "zlib-1.4-r0.apk": "fe248c7564f81bc7621033122853940ff6b0ebecda8a697b2f59e6a52c5025b5",
    "zlib-dev-1.4-r0.apk": "76ff929da583f6b19984465fe44f692a258a9120504bb90fc079757009f5d07a",
}
CC = r'''#!/bin/bash
set -eu
sys="$(dirname "$0")/root"
lib="$sys/usr/lib"
cmd=(clang --target=loongarch64-linux-musl --sysroot="$sys" -fPIE)
for flag in "$@"; do
 case "$flag" in -c|-E|-S|--version|-v|-V|-qversion|-version) exec "${cmd[@]}" "$@";; esac
done
exec "${cmd[@]}" -fuse-ld=lld -L"$lib" -Wl,--dynamic-linker=/lib/ld-musl-loongarch64.so.1 -pie -nostartfiles -nodefaultlibs "$lib/Scrt1.o" "$lib/crti.o" "$@" -lc "$lib/crtn.o"
'''


def fetch(path, url, offline):
    if not path.exists():
        require(not offline, f"missing {path.name}")
        sp.run(["curl", "-q", "--proto", "=https", "-fsSL", "--retry", "2", "--max-time", "90",
                "--max-filesize", "3000000", "-o", path, url], check=True)


def build(work, cache, offline):
    host_cache = DEFAULT / "packages"
    root, evidence, info = sysroot(work, DEFAULT / ARCH, ARCH, host_cache, True)
    host = ["env", f"LD_LIBRARY_PATH={work}/host/usr/lib", work/"host/usr/bin/apk"]
    packages = []
    for name, expected in PACKAGES.items():
        file = host_cache / ARCH / name
        if not file.exists():
            file = cache / name
            fetch(file, download_url(REPO + ARCH + "/" + name), offline)
        require(sha(file) == expected, "wrong " + name)
        packages.append(file)
    verify_packages(host, work, work, work/"source"/f"alpine-minirootfs-3.25.1-{ARCH}.tar.gz",
                    ARCH, work/"main"/ARCH, packages)
    for file in packages:
        sp.run(["tar", "--warning=no-unknown-keyword", "--no-same-owner", "-izxf", file, "-C", root], check=True)
    source = cache / SOURCE
    fetch(source, "https://cdn.openbsd.org/pub/OpenBSD/OpenSSH/portable/" + SOURCE, offline)
    require(hashlib.sha512(source.read_bytes()).hexdigest() == SHA512, "wrong OpenSSH source")
    sp.run(["tar", "-xzf", source, "-C", work], check=True)
    tree = work / "openssh-10.6p2"
    configure = tree / "configure"
    marker = "\triscv64-*)"
    text = configure.read_text()
    require(text.count(marker) == 1, "unexpected upstream configure")
    configure.write_text(text.replace(marker, "\tloongarch64-*) seccomp_audit_arch=AUDIT_ARCH_LOONGARCH64 ;;\n" + marker))
    wrapper = work / "cc"
    wrapper.write_text(CC)
    wrapper.chmod(0o700)
    env = dict(os.environ, LC_ALL="C", CC=str(wrapper), AR="llvm-ar", RANLIB="llvm-ranlib",
               NM="llvm-nm", STRIP="llvm-strip")
    flags = ["--build=x86_64-pc-linux-gnu", "--host=loongarch64-alpine-linux-musl",
             "--prefix=/usr", "--sysconfdir=/etc/ssh", "--libexecdir=/usr/lib/ssh",
             "--with-pid-dir=/run", "--with-privsep-path=/var/empty", "--with-privsep-user=sshd",
             "--with-sandbox=seccomp_filter", "--without-pam", "--without-kerberos5",
             "--disable-utmp", "--disable-wtmp", "--disable-lastlog", "--without-libedit",
             "--disable-strip", "--with-default-path=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin"]
    sp.run(["./configure", *flags], cwd=tree, env=env, check=True)
    config = (tree / "config.h").read_text().splitlines()
    require("#define SANDBOX_SECCOMP_FILTER 1" in config and
            "#define SECCOMP_AUDIT_ARCH AUDIT_ARCH_LOONGARCH64" in config, "missing seccomp configuration")
    sp.run(["make", "-j2", "sshd-auth"], cwd=tree, env=env, check=True)
    binary = work / "sshd-auth"
    sp.run(["llvm-strip", "-R", ".note.gnu.build-id", tree/"sshd-auth", "-o", binary], check=True)
    return binary, dict(source=SOURCE, sha512=SHA512, packages=PACKAGES, musl=info["packages"],
                        libc=info["loader_sha256"], configure=sha(configure), flags=flags,
                        clang=sp.check_output(["clang", "--version"], text=True).splitlines()[0],
                        builder=sha(Path(__file__)), sha256=sha(binary))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cache", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--offline", action="store_true")
    args = parser.parse_args()
    os.umask(0o077)
    args.cache.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
        binary, manifest = build(Path(tmp), args.cache.absolute(), args.offline)
        args.output.mkdir(parents=True, exist_ok=False)
        out = args.output / "sshd-auth"
        out.write_bytes(binary.read_bytes())
        out.chmod(0o700)
        (args.output / "build.json").write_text(json.dumps(manifest, indent=2) + "\n")
        print(manifest["sha256"], out)
