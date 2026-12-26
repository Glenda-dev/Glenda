#!/usr/bin/env python3
"""Run the clone3 probe against private clones of the Alpine fixtures."""

import argparse
import json
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
sys.path.insert(0, str(HERE.parent / "alpine"))
from console import Guest, IMAGE, TARGET, TRACE, copy_layer, digest, require  # noqa: E402


DEBIAN = {
    "x86_64": ("x86_64-linux-gnu", "ld-linux-x86-64.so.2"),
    "aarch64": ("aarch64-linux-gnu", "ld-linux-aarch64.so.1"),
    "riscv64": ("riscv64-linux-gnu", "ld-linux-riscv64-lp64d.so.1"),
}


def glibc_probe(arch, root, base, output, layer):
    triplet, loader = DEBIAN[arch]
    info = json.loads((base / "system/manifest.json").read_text())
    disk = base / "system.ext4"
    require(info["initial_sha256"] == digest(disk), "wrong Debian fixture")
    for name in ("libc.so.6", loader):
        sp.run(["debugfs", "-R", f"dump /usr/lib/{triplet}/{name} {name}", disk],
               cwd=output, check=True)
        require((output / name).is_file(), f"missing {name}")
    compiler = ["gcc"] if arch == "x86_64" else [
        "clang", f"--target={triplet}", f"--sysroot={root}", "-fuse-ld=lld",
        "-nostdlib", "-fPIE", HERE.parent / "rseq/glibc-start.S",
    ]
    sp.run([*compiler, "-O2", "-pie", f"-Wl,--dynamic-linker=/{loader},-rpath,/",
            "-o", "glibc", HERE / "glibc.c", "libc.so.6", loader], cwd=output, check=True)
    audit = sp.check_output(["llvm-readelf", "-ld", output / "glibc"], text=True)
    require(f"/{loader}" in audit and "[libc.so.6]" in audit and "musl" not in audit,
            "expected Debian glibc interpreter and libc")
    sp.run(["debugfs", "-w", "-f", "-", layer], cwd=output, check=True,
           input=f"write glibc /glibc\nwrite libc.so.6 /libc.so.6\n"
                 f"write {loader} /{loader}\nset_inode_field /{loader} mode 0100755\n",
           text=True)


def native_calls(guest, start, count):
    # Legacy clone fallback alone must never satisfy this probe.
    calls = [int(m[5], 16) for m in TRACE.finditer(guest.serial[start:]) if m[2] == b"435"]
    require(sum(0 < pid < 1 << 31 for pid in calls) == count,
            f"expected {count} successful clone3 calls")


def run(arch, output, image, debian, go):
    output.mkdir(mode=0o700, parents=True, exist_ok=False)
    base = TARGET / "alpine" / arch
    info = json.loads((base / "system/manifest.json").read_text())
    require(info["initial_sha256"] == digest(base / "system.ext4"), "wrong fixture")
    root = base / "probe-sysroot"
    lib = root / "usr/lib"
    sp.run([
        "clang", f"--target={arch}-linux-musl", f"--sysroot={root}", "-fuse-ld=lld",
        "-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-fPIE", "-pie",
        "-nostartfiles", "-nodefaultlibs", "-Wl,-z,now,-z,relro,-z,noexecstack",
        f"-Wl,--dynamic-linker=/lib/ld-musl-{arch}.so.1", lib / "Scrt1.o",
        lib / "crti.o", HERE / "probe.c", HERE / "vfork.S", lib / "libc.so", lib / "crtn.o",
        "-o", output / "probe",
    ], check=True)
    audit = sp.check_output(["llvm-readelf", "-hld", output / "probe"], text=True)
    require("DYN" in audit and "PIE" in audit and audit.count("(NEEDED)") == 1
            and f"/lib/ld-musl-{arch}.so.1" in audit, "expected dynamic musl PIE")
    with tempfile.TemporaryDirectory(dir=output) as td:
        layer = Path(td) / "probe.ext4"
        copy_layer(base / "system.ext4", layer)
        sp.run(["debugfs", "-w", "-f", "-", layer], cwd=output, check=True,
               input=b"write probe /vmprobe\nset_inode_field /vmprobe mode 0100755\n")
        if debian:
            glibc_probe(arch, root, debian.resolve(), Path(td), layer)
        if go:
            env = dict(os.environ, GOWORK="off", CGO_ENABLED="0", GOOS="linux", GOARCH="amd64",
                       GOPROXY="off", GOTOOLCHAIN="local")
            sp.run(["go", "build", "-trimpath", "-ldflags=-s -w", "-o", output / "goexec",
                    HERE / "testdata/exec.go"], env=env, check=True)
            sp.run(["debugfs", "-w", "-f", "-", layer], cwd=output, check=True,
                   input=b"write goexec /goexec\nset_inode_field /goexec mode 0100755\n")
        with Guest(arch, output / "run", layer, image, cmdline="glenda.log=audit init=/bin/sh trace=syscalls") as guest:
            guest.expect("/ # ")
            if debian:
                start = guest.pos
                _, console = guest.command("/glibc")
                native_calls(guest, start, 3)
                marker = "GLIBC_CLONE3_PASS 2.41 size=28"
                require(marker in console.splitlines(), "glibc automatic registration failed")
                print(marker)
            start = guest.pos
            status, console = guest.command("/vmprobe", status=None)
            native_calls(guest, start, 5)
            expected = ["CLONE3_" + token for token in
                        ("FORK", "PIDFD", "VFORK", "PASS")]
            require(status == 0 and all(line in console.splitlines() for line in expected),
                    "clone3 guest probe failed")
            print(*(line for line in console.splitlines() if line.startswith("CLONE3_")), sep="\n")
            if go:
                _, console = guest.command("/goexec")
                require("GO_EXEC_PASS" in console.splitlines(), "Go os/exec failure")
                print("GO_EXEC_PASS")
            guest.send("exit 0")
            guest.finish()
        sp.run(["e2fsck", "-fn", layer], check=True, stdout=sp.DEVNULL)
    print(arch, "clone3 probe passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--go", action="store_true", help="also test AMD64 Go os/exec")
    parser.add_argument("--image", type=Path, default=IMAGE)
    parser.add_argument("--debian", type=Path, help="optional matching Debian 13 fixture directory")
    parser.add_argument("--output", type=Path, default=TARGET / "clone3")
    parser.add_argument("arches", nargs="+", choices=("x86_64", "aarch64", "riscv64", "loongarch64"))
    args = parser.parse_args()
    if args.debian and (len(args.arches) != 1 or args.arches[0] not in DEBIAN):
        parser.error("--debian requires exactly one of x86_64, aarch64 or riscv64")
    if args.go and args.arches != ["x86_64"]:
        parser.error("--go requires x86_64")
    for arch in args.arches:
        run(arch, args.output.resolve() / arch, args.image.resolve(), args.debian, args.go)
