#!/usr/bin/env python3
"""Compact evidence index for one complete four-architecture automatic matrix."""
import argparse
import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
from automatic import LABEL, check, digest, replay  # noqa: E402


def report(out):
    summary = out/"summary.json"
    data = replay(out)
    check(summary.read_bytes() == data.encode(), "changed source summary")
    proof = json.loads(data)
    meta = proof["inputs"]
    check(set(meta["arches"]) == set(LABEL), "need the full four-ISA matrix")
    implicit = meta.get("implicit", False)
    totals = dict(boots=0, local=0, async_irq=0, poll=0, fallback=0,
                  preload_irqs=0, tickets=0, vectors=0, waits=0, remote=0, continuations=0)
    runs = {}
    seen = set()
    for arch in LABEL:
        runs[arch] = []
        for row in proof["runs"][arch]:
            check(row["log"] not in seen, "reused guest log")
            seen.add(row["log"])
            boot = row["boot"]
            selected = boot["mode"]
            request = boot["request"]
            if implicit and request == "auto":
                request = "omitted"
            totals["boots"] += 1
            totals["async_irq" if selected == "async" else selected] += 1
            totals["fallback"] += int(boot["image"] == "default")
            for key in ("preload_irqs", "tickets", "vectors", "waits", "remote", "continuations"):
                if key in row:
                    totals[key] += row[key]
            runs[arch].append([row["case"], request, selected, len(row["active"]),
                               row["preload_irqs"], row["tickets"], row.get("vectors"),
                               row.get("waits"), row.get("remote"), row.get("continuations")])
    fields = ["case", "request", "mode", "cpus", "preload_irqs", "tickets", "vectors",
              "waits", "remote", "continuations"]
    return json.dumps(dict(matrix="implicit" if implicit else "explicit", summary_sha256=digest(summary),
                           image=meta["image"], no_grant_image=meta["default"], source=meta["source"],
                           totals=totals, fields=fields, runs=runs), indent=2)+"\n"


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--replay", type=Path, required=True)
    p.add_argument("--check", type=Path, help="compare a saved index against the replayed evidence")
    args = p.parse_args()
    data = report(args.replay)
    if args.check:
        check(args.check.read_bytes() == data.encode(), "changed automatic index")
    else:
        print(data, end="")
