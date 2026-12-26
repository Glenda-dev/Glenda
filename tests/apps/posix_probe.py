#!/usr/bin/env python3
"""Check memory and file locks, FIFO rendezvous, comm, nice and mount identity on private guest disks."""
import argparse
import json
import os
from pathlib import Path
import subprocess as sp
import tempfile

from events import build
from run import Guest, IMAGE, command, digest, prepare_layer, require


STATX_MARKERS = ("STATX_FLAGS_PASS", "STATX_PATHS_PASS", "STATX_TMPFS_PASS",
                 "STATX_BIND_PASS", "STATX_ANON_PASS", "STATX_PASS")


def check_statx(output):
    markers = tuple(line for line in output.splitlines() if line.startswith("STATX_"))
    require(markers == STATX_MARKERS, "missing, duplicate or unexpected statx evidence")


def trial(arch, work, image):
    work.mkdir(mode=0o700, parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory(dir=work) as temporary:
        disk = Path(temporary) / "root.ext4"
        binaries = {"/" + name: build(arch, work, name) for name in ("ofd", "proc_fifo", "memlock", "statx")}
        layer = prepare_layer(arch, disk, None, binaries)
        with Guest(arch, work / "boot", disk, image=image) as guest:
            launch = json.loads((guest.directory / "launch.json").read_text())
            require(launch["image"] == digest(image / "glenda.img")
                    and launch["layer"] == layer["initial_sha256"], "boot identity")
            check_statx(command(guest, "/statx --private-guest", "STATX_PASS"))
            command(guest, "/ofd", "OFD_PASS")
            command(guest, "/memlock", "MLOCK_PASS")
            result = command(guest, "/proc_fifo", "POSIX_PASS")
            for marker in ("PROC_NICE_PASS", "FIFO_PASS /run/glenda.pipe",
                           "FIFO_PASS /tmp/glenda.pipe", "FIFO_PASS /root/glenda.pipe"):
                require(marker in result.splitlines(), "missing " + marker)
            guest.send("exit 0")
            guest.finish()
        sp.run(["e2fsck", "-fn", disk], check=True, stdout=sp.DEVNULL)
        print(arch, "statx/mlock/OFD/comm/nice/FIFO passed", flush=True)


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser()
    parser.add_argument("--image", type=Path, default=IMAGE)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("arches", nargs="+", choices=["x86_64", "aarch64", "riscv64", "loongarch64"])
    args = parser.parse_args()
    for arch in args.arches:
        trial(arch, args.output.resolve() / arch, args.image.resolve(strict=True))
