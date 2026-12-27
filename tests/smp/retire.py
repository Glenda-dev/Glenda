#!/usr/bin/env python3
"""Force exit_group against sibling permits and reconcile all CPU queues."""
import argparse
import json
from pathlib import Path
import re
import sys
import tempfile

sys.dont_write_bytecode = True
from run import BASE, COUNTS, MACHINES, build, check, digest, launch  # noqa: E402
from receipts import drain  # noqa: E402

SOURCE = Path(__file__).with_suffix(".c")


def parse(log, n, depth, batch):
    lines = log.read_text(errors="replace").splitlines()
    check(not any(s.startswith(("GLENDA:FAIL", "GLENDA:FAULT ", "GLENDA:EXCEPTION"))
                  for s in lines), "guest fault")
    exits = [s for s in lines if s.startswith("GLENDA:TRACE t=1 a=1003 ")]
    check(len(exits) == 1 and re.fullmatch(r"GLENDA:TRACE t=1 a=1003 b=0x1 c=0x0 d=0x[0-9a-f]+",
                                         exits[0]), "incorrect exit")
    markers = [f"GLENDA:DISPATCH_SET cpus={n} first=0 offline=256",
               f"GLENDA:CPU_MODE local=1 depth={depth}", "SMP_EXIT sibling ready", exits[0],
               f"GLENDA:CPU_RETIRED count={n}", "GLENDA:FLUSH status=0", "GLENDA:ENVIRONMENT_REAPED"]
    check(all(lines.count(s) == 1 for s in markers) and sorted(markers, key=lines.index) == markers,
          "exit or retirement missing or out of order")
    return dict(cpus=n, depth=depth, batch=batch, log=digest(log),
                channels=drain(lines, set(range(n)), depth, batch))


def replay(path):
    meta = json.loads((path / "inputs.json").read_text())
    sizes = meta["cpus"]
    check(sizes and len(sizes) == len(set(sizes)) and set(sizes) <= set(COUNTS)
          and meta["arch"] in MACHINES and meta["source"] == digest(SOURCE), "invalid trial")
    rows = [parse(path / f"exit-{n}-{depth}.log", n, depth, batch)
            for n in sizes for depth, batch in ((1, 1), (2, 4))]
    check(len(rows) == len(list(path.glob("*.log"))), "extra or missing exit trial")
    return dict(inputs=meta, trials=rows)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=MACHINES)
    parser.add_argument("--image", type=Path)
    parser.add_argument("--root", type=Path)
    parser.add_argument("--sysroot", type=Path)
    parser.add_argument("--cpus", nargs="+", type=int, choices=COUNTS, default=COUNTS)
    parser.add_argument("--report", type=Path)
    parser.add_argument("--replay", type=Path)
    args = parser.parse_args()
    if args.replay:
        print(json.dumps(replay(args.replay), indent=2))
        return
    if not (args.arch and args.image and args.report):
        parser.error("provide --arch, --image and --report, or --replay")
    out = args.report
    out.mkdir(parents=True)
    root = args.root or BASE / args.arch / "base.ext4"
    sysroot = args.sysroot or BASE / args.arch / "probe-sysroot"
    meta = dict(arch=args.arch, cpus=args.cpus, image=digest(args.image), root=digest(root),
                source=digest(SOURCE), binaries={})
    with tempfile.TemporaryDirectory() as td:
        for n in args.cpus:
            app, src = Path(td) / f"exit-{n}", Path(td) / f"exit-{n}.c"
            src.write_text(f"#define CPUS {n}\n" + SOURCE.read_text())
            build(sysroot, app, args.arch, src)
            meta["binaries"][n] = digest(app)
            for depth, batch in ((1, 1), (2, 4)):
                log = out / f"exit-{n}-{depth}.log"
                launch(args.image, root, app, n, log, args.arch,
                       extra=(f"glenda.smp.depth={depth}", f"glenda.smp.batch={batch}"))
                row = parse(log, n, depth, batch)
                print(n, depth, sum(v["received"] for v in row["channels"]), flush=True)
    (out / "inputs.json").write_text(json.dumps(meta, indent=2) + "\n")
    (out / "summary.json").write_text(json.dumps(replay(out), indent=2) + "\n")


if __name__ == "__main__":
    main()
