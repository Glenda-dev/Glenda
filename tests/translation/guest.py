#!/usr/bin/env python3
"""Run the translation probe against private clones of the Alpine fixtures."""

import argparse
import json
from pathlib import Path
import re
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
    with tempfile.TemporaryDirectory(dir=output) as td:
        layer = Path(td) / "probe.ext4"
        copy_layer(base / "system.ext4", layer)
        sp.run(["debugfs", "-w", "-f", "-", layer], cwd=output, check=True,
               input=b"write probe /vmprobe\nset_inode_field /vmprobe mode 0100755\n")
        with Guest(arch, output / "run", layer, image) as guest:
            guest.expect("/ # ")
            _, console = guest.command("/vmprobe")
            require("GLENDA_TRANSLATION_PASS" in console.splitlines(), console)
            # A premature crash elsewhere must not satisfy a SIGSEGV check.
            match = re.search(r"GLENDA_TRANSLATION_ADDRESS (0x[0-9a-f]+)", console)
            require(match, console)
            addr = match.group(1)
            faults = re.findall(
                r"GLENDA:FAULT .*?addr=(0x[0-9a-f]+) write=(\w+) execute=(\w+)", console
            )
            require(faults == [
                (addr, "false", "true"), (addr, "true", "false"),
                (addr, "false", "false"), (addr, "false", "false"),
            ], console)
            guest.send("exit 0")
            guest.finish()
        sp.run(["e2fsck", "-fn", layer], check=True, stdout=sp.DEVNULL)
    print(arch, "translation probe passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--image", type=Path, default=IMAGE)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("arches", nargs="+", choices=("aarch64", "riscv64", "x86_64", "loongarch64"))
    args = parser.parse_args()
    for arch in args.arches:
        run(arch, args.output.resolve() / arch, args.image.resolve())
