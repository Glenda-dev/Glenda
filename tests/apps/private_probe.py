#!/usr/bin/env python3
"""Build and exercise a dynamic musl probe in a disposable guest volume."""
import argparse
import json
import os
from pathlib import Path
import subprocess as sp
import tempfile

from events import build
from run import Guest, IMAGE, command, digest, prepare_layer, require


def trial(arch, work, image, name, stages):
    work.mkdir(mode=0o700, parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory(dir=work) as temporary:
        disk = Path(temporary) / "root.ext4"
        binaries = {"/" + name: build(arch, work, name)}
        layer = prepare_layer(arch, disk, None, binaries)
        with Guest(arch, work / "boot", disk, image=image) as guest:
            launch = json.loads((guest.directory / "launch.json").read_text())
            require(launch["image"] == digest(image / "glenda.img")
                    and launch["layer"] == layer["initial_sha256"], "boot identity")
            result = command(guest, f"/{name} --private-guest", stages[-1])
            prefix = stages[-1].removesuffix("PASS")
            markers = [line for line in result.splitlines() if line.startswith(prefix)]
            require(markers == stages, f"{name} probe stages")
            guest.send("exit 0")
            guest.finish()
        sp.run(["e2fsck", "-fn", disk], check=True, stdout=sp.DEVNULL)
        print(arch, name, "passed", flush=True)


def main(name, stages):
    os.umask(0o077)
    parser = argparse.ArgumentParser()
    parser.add_argument("--image", type=Path, default=IMAGE)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("arches", nargs="+", choices=["x86_64", "aarch64", "riscv64", "loongarch64"])
    args = parser.parse_args()
    for arch in args.arches:
        trial(arch, args.output.resolve() / arch, args.image.resolve(strict=True), name, stages)
