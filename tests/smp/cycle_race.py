#!/usr/bin/env python3
"""Observe both natural and asynchronous receipt orders. No retries."""
import argparse
import json
from pathlib import Path
import sys
import tempfile

sys.dont_write_bytecode = True
from run import BASE, MACHINES, build, check, digest, launch  # noqa: E402
from cycle_witness import PROBE, MODES, SOURCE, variant, witness  # noqa: E402


def replay(out):
    meta = json.loads((out / "inputs.json").read_text())
    check(meta["arch"] in MACHINES and meta["source"] == digest(SOURCE)
          and meta["probe"] == digest(PROBE), "changed sources")
    check(len(list(out.glob("*.log"))) == 6, "trial count")
    rows = []
    for mode in MODES:
        for i in range(2):
            name = f"{mode}-{i}"
            binary = out / (name + ".elf")
            check(digest(binary) == meta["binaries"][name], "modified binary")
            rows.append(witness(out / (name + ".log"), mode, i, binary,
                                admission=meta.get("admission", False)))
    return dict(inputs=meta, results=rows)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=MACHINES)
    parser.add_argument("--image", type=Path)
    parser.add_argument("--root", type=Path)
    parser.add_argument("--sysroot", type=Path)
    choice = parser.add_mutually_exclusive_group(required=True)
    choice.add_argument("--report", type=Path)
    choice.add_argument("--replay", type=Path)
    args = parser.parse_args()
    if args.replay:
        actual = json.dumps(replay(args.replay), indent=2) + "\n"
        check(actual == (args.replay / "summary.json").read_text(), "changed evidence")
        print(actual, end="")
        return
    if not (args.arch and args.image):
        parser.error("--arch and --image required")
    out = args.report
    out.mkdir(parents=True)
    root = args.root or BASE / args.arch / "base.ext4"
    sysroot = args.sysroot or BASE / args.arch / "probe-sysroot"
    meta = dict(arch=args.arch, image=digest(args.image), root=digest(root),
                source=digest(SOURCE), probe=digest(PROBE), admission=True, binaries={})
    for mode in MODES:
        for i in range(2):
            name = f"{mode}-{i}"
            app = out / (name + ".elf")
            with tempfile.TemporaryDirectory() as td:
                src = Path(td) / "task.c"
                src.write_text(variant(mode, i))
                build(sysroot, app, args.arch, src)
            meta["binaries"][name] = digest(app)
            log = out / (name + ".log")
            pressure = "1" if mode == "quick" else mode
            launch(args.image, root, app, 2, log, args.arch, extra=(
                f"glenda.cpu.cycle={i}", f"glenda.cpu.cycle_pressure={pressure}",
                "glenda.smp.depth=2", "glenda.smp.batch=4"))
            print(name, flush=True)
    (out / "inputs.json").write_text(json.dumps(meta, indent=2) + "\n")
    (out / "summary.json").write_text(json.dumps(replay(out), indent=2) + "\n")


if __name__ == "__main__":
    main()
