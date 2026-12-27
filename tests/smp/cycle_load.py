#!/usr/bin/env python3
"""Force evacuation with both a running and a queued Linux permit."""
import argparse
import json
from pathlib import Path
import sys
import tempfile

sys.dont_write_bytecode = True
from run import BASE, MACHINES, build, check, digest, launch  # noqa: E402
from cycle_witness import PROBE, SOURCE, parse, variant, witness  # noqa: E402


def replay(out):
    meta = json.loads((out / "inputs.json").read_text())
    check(meta["arch"] in MACHINES and meta["source"] == digest(SOURCE), "unexpected input")
    check(len(list(out.glob("*.log"))) == 2, "trial count")
    if meta.get("admission"):
        check(meta["probe"] == digest(PROBE), "changed compute window")
        results = []
        for i in range(2):
            elf = out / f"pressure-{i}.elf"
            check(meta["binaries"][i] == digest(elf), "modified binary")
            results.append(witness(out / f"pressure-{i}.log", "compute", i, elf))
        return dict(inputs=meta, results=results)
    return dict(inputs=meta, results=[parse(out / f"pressure-{i}.log", i, events=meta.get("events", False)) for i in range(2)])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=MACHINES)
    parser.add_argument("--image", type=Path)
    parser.add_argument("--root", type=Path)
    parser.add_argument("--sysroot", type=Path)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--report", type=Path)
    mode.add_argument("--replay", type=Path)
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
    meta = dict(arch=args.arch, events=True, image=digest(args.image), root=digest(root),
                source=digest(SOURCE), probe=digest(PROBE), admission=True, binaries=[])
    with tempfile.TemporaryDirectory() as td:
        for i in range(2):
            src, app = Path(td) / "task.c", out / f"pressure-{i}.elf"
            src.write_text(variant("compute", i))
            build(sysroot, app, args.arch, src)
            meta["binaries"].append(digest(app))
            log = out / f"pressure-{i}.log"
            launch(args.image, root, app, 2, log, args.arch, extra=(
                f"glenda.cpu.cycle={i}", "glenda.cpu.cycle_pressure=compute",
                "glenda.smp.depth=2", "glenda.smp.batch=4"))
            print(i, parse(log, i)["full"], flush=True)
    (out / "inputs.json").write_text(json.dumps(meta, indent=2) + "\n")
    (out / "summary.json").write_text(json.dumps(replay(out), indent=2) + "\n")


if __name__ == "__main__":
    main()
