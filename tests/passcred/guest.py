#!/usr/bin/env python3
"""Run the passcred probe against private clones of the Alpine fixtures."""

import argparse
import json
from pathlib import Path
import subprocess as sp
import sys
import tempfile

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
sys.path.insert(0, str(HERE.parent / "alpine"))
from console import Guest, IMAGE, TARGET, copy_layer, digest, require  # noqa: E402


def run(arch, output, image):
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
        lib / "crti.o", HERE / "probe.c", lib / "libc.so", lib / "crtn.o",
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
        with Guest(arch, output / "run", layer, image) as guest:
            guest.expect("/ # ")
            status, console = guest.command("/vmprobe", status=None)
            expected = ["PASSCRED_" + name for name in
                        ("AGETTY", "STREAM", "DGRAM", "SEQPACKET", "PASS")]
            require(status == 0 and all(marker in console.splitlines() for marker in expected),
                    "Unix socket credentials probe failed")
            print(*(line for line in console.splitlines() if line.startswith("PASSCRED")), sep="\n")
            guest.send("exit 0")
            guest.finish()
        sp.run(["e2fsck", "-fn", layer], check=True, stdout=sp.DEVNULL)
    print(arch, "passcred probe passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--image", type=Path, default=IMAGE)
    parser.add_argument("--output", type=Path, default=TARGET / "passcred")
    parser.add_argument("arches", nargs="+", choices=("aarch64", "riscv64", "x86_64", "loongarch64"))
    args = parser.parse_args()
    for arch in args.arches:
        run(arch, args.output.resolve() / arch, args.image.resolve())
