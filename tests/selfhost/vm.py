#!/usr/bin/env python3
"""Exercise sparse reservations, CoW and full-loan RX copies on a private root."""

import argparse
from functools import partial
from pathlib import Path
import re
import subprocess as sp
import sys
import tempfile

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
sys.path[:0] = [str(HERE.parent / "alpine"), str(HERE.parents[1] / "tools/selfhost")]
from console import Guest, IMAGE, TARGET, copy_layer, require  # noqa: E402
from run import command  # noqa: E402


def build(arch, source, executable):
    root = TARGET / "alpine" / arch / "probe-sysroot"
    lib = root / "usr/lib"
    sp.run([
        "clang", f"--target={arch}-linux-musl", f"--sysroot={root}", "-fuse-ld=lld",
        "-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-fPIE", "-pie",
        "-nostartfiles", "-nodefaultlibs", "-Wl,-z,now,-z,relro,-z,noexecstack",
        f"-Wl,--dynamic-linker=/lib/ld-musl-{arch}.so.1", lib / "Scrt1.o",
        lib / "crti.o", HERE / source, lib / "libc.so", lib / "crtn.o",
        "-o", executable,
    ], check=True)


def probe(arch, image, disk, output, memory_mib, shared=False, bench=False):
    output.mkdir(parents=True, mode=0o700, exist_ok=False)
    source = "shared.c" if shared else "map.c" if bench else "vm.c"
    build(arch, source, output / "vmprobe")
    with tempfile.TemporaryDirectory(dir=output) as td:
        layer = Path(td) / "vm.ext4"
        copy_layer(disk, layer)
        install = b"write ../vmprobe /vmprobe\nset_inode_field /vmprobe mode 0100755\n"
        if not shared:
            data = Path(td) / "vm.data"
            data.write_bytes(bytes((i * 73 + (i >> 12) + (i >> 20)) & 255 for i in range(4 << 20)))
            install += b"write vm.data /vm.data\n"
        sp.run(["debugfs", "-w", "-f", "-", layer], cwd=td, check=True, input=install)
        builder = partial(command, memory_mib=memory_mib, persist=True) if memory_mib != 2048 else None
        with Guest(arch, output / "run", layer, image, cmd_builder=builder) as guest:
            guest.expect("/ # ", timeout=180)
            status, console = guest.command("/vmprobe", timeout=120, status=None)
            marker = "GLENDA_SHARED_PASS" if shared else "GLENDA_VM_PASS"
            require(status == 0 and marker in console.splitlines(), console)
            if bench:
                rows = re.findall(r"^(?: [0-9]+){7}$", console, re.M)
                require(len(rows) == 3, "missing or repeated timing samples")
            guest.send("exit 0")
            guest.finish(90)
        sp.run(["e2fsck", "-fn", layer], check=True, stdout=sp.DEVNULL)
        if shared:
            persisted = sp.check_output(["debugfs", "-R", "cat /mapped.data", layer])
            require(persisted == b"abc", "shared exit writeback lost or extended mapped data")
    if bench:
        print("ms: anon pread_first pread_again protect_rx unmap_anon file_rx unmap_file")
        print(*rows, sep="\n")
    print(arch, memory_mib, "MiB", "shared" if shared else "VM", "probe passed")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=("x86_64", "aarch64", "riscv64"))
    parser.add_argument("--image", type=Path, default=IMAGE)
    parser.add_argument("--disk", type=Path, required=True, help="source disk, cloned before use")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--memory-mib", type=int, default=16384)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--bench", action="store_true", help="time three rounds of 32 x 4 MiB mappings")
    mode.add_argument("--shared", action="store_true", help="exercise shared file mappings")
    args = parser.parse_args()
    probe(args.arch, args.image.resolve(), args.disk.resolve(), args.output.resolve(), args.memory_mib, args.shared, args.bench)
