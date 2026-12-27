#!/usr/bin/env python3
"""Verify repeated AArch64, RV64 and LoongArch64 user data and code replacement in a shared root."""

import argparse
import json
from pathlib import Path
import sys
import tempfile

sys.dont_write_bytecode = True
from run import BASE, HERE, MACHINES, build, check, digest, launch, parse  # noqa: E402


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", type=Path)
    parser.add_argument("--report", type=Path)
    parser.add_argument("--replay", type=Path)
    parser.add_argument("--arch", choices=("aarch64", "riscv64", "loongarch64"), default="aarch64")
    parser.add_argument("--root", type=Path)
    parser.add_argument("--sysroot", type=Path)
    opts = parser.parse_args()
    directory = opts.replay or opts.report
    if not directory or not (opts.replay or opts.image):
        parser.error("supply --image and --report or --replay")
    log = directory / "remap.log"
    if not opts.replay:
        opts.root = opts.root or BASE / opts.arch / "base.ext4"
        opts.sysroot = opts.sysroot or BASE / opts.arch / "probe-sysroot"
        check(opts.root.is_file() and opts.image.is_file(), "regular image files required")
        directory.mkdir(parents=True)
        with tempfile.TemporaryDirectory() as td:
            app = Path(td) / "remap"
            source = HERE / "remap.c"
            build(opts.sysroot, app, opts.arch, source)
            meta = dict(
                arch=opts.arch,
                machine=MACHINES[opts.arch][0],
                cpu=MACHINES[opts.arch][1],
                accel="tcg",
                image=digest(opts.image),
                root=digest(opts.root),
                app=digest(app),
                source=digest(source),
            )
            (directory / "inputs.json").write_text(json.dumps(meta, indent=2) + "\n")
            launch(opts.image, opts.root, app, 4, log, opts.arch)
    inputs = json.loads((directory / "inputs.json").read_text())
    arch = inputs["arch"]
    check(arch in ("aarch64", "riscv64", "loongarch64") and (inputs["machine"], inputs["cpu"]) == MACHINES[arch]
          and inputs["accel"] == "tcg", "invalid remap platform")
    result = parse(log, 4, arch, remap=True)
    print(json.dumps(dict(inputs=inputs, run=result), indent=2))


if __name__ == "__main__":
    main()
