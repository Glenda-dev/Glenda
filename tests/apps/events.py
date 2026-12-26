#!/usr/bin/env python3
"""Check eventfd and epoll through a dynamic musl binary on real guest boots."""
import argparse
import json
import os
from pathlib import Path
import subprocess as sp
import sys

sys.dont_write_bytecode = True
from run import Guest, TARGET, WORK, TRACE, command, digest, prepare_layer, require


def build(arch, root, name="events"):
    sysroot = TARGET / "alpine" / arch / "probe-sysroot"
    lib = sysroot / "usr/lib"
    out = root / name
    sp.run(["clang", f"--target={arch}-linux-musl", f"--sysroot={sysroot}", "-fuse-ld=lld",
            "-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-fPIE", "-pie",
            "-nostartfiles", "-nodefaultlibs", "-Wl,-z,now,-z,relro,-z,noexecstack",
            f"-Wl,--dynamic-linker=/lib/ld-musl-{arch}.so.1", lib / "Scrt1.o", lib / "crti.o",
            Path(__file__).with_name(name + ".c"), lib / "libc.so", lib / "crtn.o", "-o", out], check=True)
    return out


def check(arch, root, image, execveat=False, chroot=False, seccomp=False, rights=False, sigio=False, counter=False, queries=False):
    root.mkdir(parents=True, exist_ok=False)
    binary = build(arch, root)
    accounting = build(arch, root, "accounting")
    disk = root / "root.ext4"
    extras = {"/events": binary, "/accounting": accounting}
    if arch == "x86_64":
        extras["/x86"] = build(arch, root, "x86")
    if execveat:
        extras["/check-at"] = build(arch, root, "execveat")
    if chroot:
        extras["/outside"] = build(arch, root, "chroot")
        extras["/jail/inside"] = extras["/outside"]
    if seccomp:
        extras["/filter"] = build(arch, root, "seccomp")
    if rights:
        extras["/rights"] = build(arch, root, "rights")
    if sigio:
        extras["/sigio"] = build(arch, root, "sigio")
    if counter:
        extras["/counter"] = build(arch, root, "counter")
    if queries:
        extras["/queries"] = build(arch, root, "queries")
    prepare_layer(arch, disk, None, extras)
    with Guest(arch, root / "boot", disk, image=image) as g:
        command(g, "uname -m", arch)
        if arch == "x86_64":
            command(g, "/x86", "AMD64 TLS stat signal XMM passed")
        command(g, "/events", "eventfd and epoll passed", timeout=30)
        command(g, "/accounting", "pidfd waitid accounting passed", timeout=45)
        if execveat:
            command(g, "/check-at", "execveat dirfd empty path shebang passed")
        if chroot:
            command(g, "mkdir /jail/sub /jail/lib")
            command(g, f"cp -L /lib/ld-musl-{arch}.so.1 /jail/lib/")
            command(g, "/outside", "chroot directory symlink fork exec passed")
            command(g, "test -x /outside && test -x /jail/inside && test ! -e /jail/imported")
        if seccomp:
            command(g, "/filter", "seccomp filter tsync exec sigsys passed")
        if rights:
            command(g, "/rights", "SCM_RIGHTS stream peek cleanup passed")
        if sigio:
            command(g, "/sigio", "Unix stream SIGIO passed")
        if counter:
            command(g, "/counter", "ARM64 EL0 virtual counter only")
        if queries:
            command(g, "/queries", "capget sched_getparam passed")
        command(g, "sync")
        g.expect("/ # ")
        g.send("exit 0")
        g.finish(60)
    require(b"GLENDA:FLUSH status=0" in g.serial and b"GLENDA:DENIED" not in g.serial, "guest error")
    require(not any(int(e[2]) < 1000 and int(e[5], 16) == 2**64 - 38
                    for e in TRACE.finditer(g.serial)), "ENOSYS")
    with (root / "fsck.log").open("wb") as out:
        sp.run(["e2fsck", "-fn", disk], check=True, stdout=out, stderr=sp.STDOUT)
    report = dict(arch=arch, image=digest(image / "glenda.img"), events=digest(binary), accounting=digest(accounting), status="pass")
    if arch == "x86_64":
        report["x86"] = digest(extras["/x86"])
    if execveat:
        report["execveat"] = digest(extras["/check-at"])
    if chroot:
        report["chroot"] = digest(extras["/outside"])
    if seccomp:
        report["seccomp"] = digest(extras["/filter"])
    if rights:
        report["rights"] = digest(extras["/rights"])
    if sigio:
        report["sigio"] = digest(extras["/sigio"])
    if counter:
        report["counter"] = digest(extras["/counter"])
    if queries:
        report["queries"] = digest(extras["/queries"])
    (root / "report.json").write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("label")
    parser.add_argument("--image", type=Path, required=True)
    parser.add_argument("--arch", nargs="+", choices=("aarch64", "riscv64", "x86_64", "loongarch64"), default=["aarch64", "riscv64"])
    parser.add_argument("--execveat", action="store_true")
    parser.add_argument("--chroot", action="store_true")
    parser.add_argument("--seccomp", action="store_true")
    parser.add_argument("--work", type=Path, default=WORK)
    parser.add_argument("--rights", action="store_true")
    parser.add_argument("--sigio", action="store_true")
    parser.add_argument("--counter", action="store_true")
    parser.add_argument("--queries", action="store_true")
    args = parser.parse_args()
    require(not args.counter or args.arch == ["aarch64"], "--counter requires --arch aarch64")
    require(args.label.isalnum(), "alphanumeric label only")
    failures = []
    for arch in args.arch:
        try:
            check(arch, args.work / args.label / arch, args.image.resolve(), args.execveat, args.chroot, args.seccomp, args.rights, args.sigio, args.counter, args.queries)
        except Exception as error:
            failures.append(arch)
            print(arch, error, flush=True)
    sys.exit(bool(failures))
