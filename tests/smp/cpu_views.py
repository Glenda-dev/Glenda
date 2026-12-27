#!/usr/bin/env python3
"""Compare CPU files and default affinity in an unmodified Glenda Linux image."""
import argparse
import json
from pathlib import Path
import re
import sys
import tempfile

sys.dont_write_bytecode = True
from run import BASE, COUNTS, HERE, MACHINES, build, check, digest, launch  # noqa: E402

SOURCE = HERE / "cpu_views.c"


def stats(block, cpus):
    totals = None
    rows = {}
    counters = {}
    for line in block:
        fields = line.split()
        if not fields or fields[0].startswith("GLENDA:"):
            continue
        key, values = fields[0], [int(s) for s in fields[1:]]
        check(all(0 <= n < 1 << 64 for n in values), "invalid counts")
        if key == "cpu":
            check(totals is None and len(values) == 10, "wrong aggregate")
            totals = values
        elif re.fullmatch(r"cpu[0-9]+", key):
            cpu = int(key[3:])
            check(cpu not in rows and len(values) == 10, "duplicate or truncated CPU row")
            rows[cpu] = values
        else:
            check(key in ("intr", "ctxt", "btime") and key not in counters and len(values) == 1,
                  "unexpected stat record")
            counters[key] = values[0]
    check(set(rows) == set(range(cpus)), "wrong CPU set in /proc/stat")
    check(totals == [sum(v) for v in zip(*rows.values())], "incorrect /proc/stat totals")
    check(len(counters) == 3, "missing counters")
    return dict(totals=totals, rows=[rows[i] for i in range(cpus)], **counters)


def parse(log, cpus):
    lines = log.read_text(errors="replace").splitlines()
    roots = [s for s in lines if s.startswith("root=")]
    check(len(roots) == 1 and roots[0].endswith(f" cpus={cpus}"), "wrong boot count")
    check(not any(s.startswith(("GLENDA:FAIL", "GLENDA:EXCEPTION", "GLENDA:FAULT "))
                  for s in lines), "guest failed")
    masks = [s for s in lines if s.startswith("SMP_AFFINITY ")]
    check(masks == [f"SMP_AFFINITY {(1 << cpus) - 1:08b}"], "affinity mismatch")
    tags = [masks[0], "SMP_ONLINE", "SMP_CPUINFO", "SMP_STAT_BEFORE", "SMP_STAT_AFTER",
            "SMP_VIEWS_OK", "GLENDA:FLUSH status=0", "GLENDA:ENVIRONMENT_REAPED"]
    check(all(lines.count(tag) == 1 for tag in tags), "incomplete or repeated report")
    indices = [lines.index(tag) for tag in tags]
    check(indices == sorted(indices), "wrong record order")
    _, online, info, first, last, end, _, _ = indices
    span = "0" if cpus == 1 else f"0-{cpus-1}"
    check(lines[online+1:info] == [span], "wrong sysfs online set")
    ids = [int(m[1]) for s in lines[info+1:first]
           if (m := re.fullmatch(r"processor\s*:\s*(\d+)", s))]
    check(ids == list(range(cpus)), "wrong cpuinfo online set")
    before, after = stats(lines[first+1:last], cpus), stats(lines[last+1:end], cpus)
    check(after["btime"] == before["btime"] and after["ctxt"] > before["ctxt"],
          "boot time changed or no new dispatches")
    check(after["totals"][0] > before["totals"][0], "no measured user ticks")
    check(all(x <= y for a, b in zip(before["rows"], after["rows"]) for x, y in zip(a, b)),
          "nonmonotone CPU sample")
    return dict(cpus=cpus, before=before, after=after, evidence=lines[indices[0]:end+1],
                log_sha256=digest(log))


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
    directory = args.replay or args.report
    if not directory or not (args.replay or args.arch and args.image):
        parser.error("provide --arch, --image and --report, or --replay")
    if not args.replay:
        root = args.root or BASE / args.arch / "base.ext4"
        sysroot = args.sysroot or BASE / args.arch / "probe-sysroot"
        directory.mkdir(parents=True)
        with tempfile.TemporaryDirectory() as td:
            app = Path(td) / "views"
            build(sysroot, app, args.arch, SOURCE)
            meta = dict(arch=args.arch, cpus=args.cpus, root=digest(root),
                        image=digest(args.image), source=digest(SOURCE), app=digest(app))
            (directory / "inputs.json").write_text(json.dumps(meta, indent=2) + "\n")
            for n in args.cpus:
                launch(args.image, root, app, n, directory / f"cpu-{n}.log", args.arch)
    meta = json.loads((directory / "inputs.json").read_text())
    counts = meta["cpus"]
    check(meta["arch"] in MACHINES and counts and len(counts) == len(set(counts))
          and all(n in COUNTS for n in counts), "wrong configuration")
    rows = [parse(directory / f"cpu-{n}.log", n) for n in counts]
    data = json.dumps(dict(inputs=meta, runs=rows), indent=2)
    if not args.replay:
        (directory / "summary.json").write_text(data + "\n")
    print(data)


if __name__ == "__main__":
    main()
