#!/usr/bin/env python3
"""Verify repeated AArch64 user data and code replacement in a shared root."""

import argparse
import json
from pathlib import Path
import sys
import tempfile

sys.dont_write_bytecode = True
from run import BASE, HERE, build, check, digest, launch, parse  # noqa: E402


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", type=Path)
    parser.add_argument("--report", type=Path)
    parser.add_argument("--replay", type=Path)
    parser.add_argument("--root", type=Path, default=BASE / "aarch64/base.ext4")
    parser.add_argument("--sysroot", type=Path, default=BASE / "aarch64/probe-sysroot")
    opts = parser.parse_args()
    directory = opts.replay or opts.report
    if not directory or not (opts.replay or opts.image):
        parser.error("supply --image and --report or --replay")
    log = directory / "remap.log"
    if not opts.replay:
        check(opts.root.is_file() and opts.image.is_file(), "regular image files required")
        directory.mkdir(parents=True)
        with tempfile.TemporaryDirectory() as td:
            app = Path(td) / "remap"
            source = HERE / "remap.c"
            build(opts.sysroot, app, "aarch64", source)
            meta = dict(
                arch="aarch64",
                machine="virt,acpi=off,gic-version=3",
                cpu="cortex-a72",
                accel="tcg",
                image=digest(opts.image),
                root=digest(opts.root),
                app=digest(app),
                source=digest(source),
            )
            (directory / "inputs.json").write_text(json.dumps(meta, indent=2) + "\n")
            launch(opts.image, opts.root, app, 4, log, "aarch64")
    inputs = json.loads((directory / "inputs.json").read_text())
    result = parse(log, 4, "aarch64", remap=True)
    print(json.dumps(dict(inputs=inputs, run=result), indent=2))


if __name__ == "__main__":
    main()
