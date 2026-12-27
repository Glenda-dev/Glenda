"""Rebuild a paired loader report from the original serial captures."""
import argparse
import json
from pathlib import Path
import re
import statistics

import loader_cost as cost

c = cost.c


def paired(root, disk, interleaved=False):
    data = {}
    captures = set()
    variants = ("before", "after") if interleaved else ("base", "reuse")
    for variant in variants:
        image = root / variant
        runs = {}
        plan = [("mixed", "tail", 4), ("mixed", "tail", 8),
                ("fork", "fork", 4), ("fork", "fork", 8), ("full", "long", 8)]
        if interleaved:
            # Two fresh control and candidate boots in reverse order.
            sequence = (1, 4) if variant == "after" else (2, 3)
            plan.extend(("mixed", f"switch{i}", 8) for i in sequence)
        for case, label, n in plan:
            folder = root / f"{variant}-{label}-{n}"
            args = argparse.Namespace(arch="x86_64", disk=disk, image=image, cpus=n, case=case,
                                      output=folder, replay=True)
            cost.run(args)
            report = c.read(folder / "report.json")
            capture = report["evidence"]["serial"]
            c.require(capture not in captures, "repeated serial capture")
            captures.add(capture)
            serial = c.clean((folder / "boot/serial.log").read_bytes())
            stats = [line for line in serial.splitlines() if line.startswith(b"GLENDA:SYNC_STATS")]
            c.require(len(stats) == 1, "missing checkpoint data")
            match = re.fullmatch(rb"GLENDA:SYNC_STATS count=(\d+) barriers=(\d+) total_ns=(\d+)"
                                 rb" read_ns=(\d+) write_ns=(\d+) flush_ns=(\d+)", stats[0])
            c.require(match, "invalid checkpoint data")
            fields = ("count", "barriers", "total_ns", "read_ns", "write_ns", "flush_ns")
            timings = {}
            for mode, rows in report["batch"].items():
                elapsed = [row[0] for row in rows[1:]]
                timings[mode] = dict(warmup_ns=rows[0][0], measured_ns=elapsed,
                                     mean_ns=round(statistics.mean(elapsed)),
                                     median_ns=round(statistics.median(elapsed)), max_ns=max(elapsed))
            key = label if label.startswith("switch") else f"{case}-{n}"
            runs[key] = dict(probe_sha256=report["probe"],
                             serial_sha256=capture,
                             checkpoints=dict(zip(fields, map(int, match.groups()))),
                             timings=timings)
        data[variant] = dict(image_sha256=c.digest(image / "glenda.img"),
                             manifest_sha256=c.digest(image / "boot.index"), runs=runs)
    a, b = variants
    c.require(data[a]["image_sha256"] != data[b]["image_sha256"], "identical images")
    return dict(arch="x86_64", memory_mib=2048, source_sha256=c.digest(disk), **data)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--disk", required=True, type=Path)
    parser.add_argument("--root", required=True, type=Path)
    parser.add_argument("--report", required=True, type=Path)
    parser.add_argument("--verify", action="store_true")
    parser.add_argument("--interleaved", action="store_true")
    args = parser.parse_args()
    result = paired(args.root, args.disk, args.interleaved)
    if args.verify:
        c.require(result == c.read(args.report), "timings or identity changed")
    else:
        with args.report.open("x") as output:
            json.dump(result, output, indent=2)
            output.write("\n")
