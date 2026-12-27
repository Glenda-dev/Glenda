#!/usr/bin/env python3
"""Replay a four-architecture comparison with common CPU, buffer and mode coverage."""
import argparse
import json
from pathlib import Path
import statistics
import subprocess as sp
import sys

sys.dont_write_bytecode = True
from wall import BUFFERS, MACHINES, check, digest  # noqa: E402


def matrix(folders):
    runs, signature = {}, None
    for path in folders:
        data = sp.check_output([sys.executable, "-B", Path(__file__).with_name("wall.py"), "--replay", path])
        result = json.loads(data)
        meta = result["inputs"]
        arch = meta["arch"]
        check(arch not in runs, "duplicate platform")
        modes = meta.get("modes", ["off", "on"])
        check(set(modes) >= {"off", "on"} or set(modes) >= {"default", "disabled"}, "missing reference")
        keys = (meta["image"], meta["source"], meta["cpus"], modes, meta["rounds"])
        if signature is None:
            signature = keys
        check(signature == keys, "incompatible images or controls")
        rows = []
        for n in meta["cpus"]:
            for buf in BUFFERS:
                for mode in modes:
                    samples = [r for r in result["runs"]
                               if r["cpus"] == n and r["buffer"] == buf and r["mode"] == mode]
                    check(len(samples) == meta["rounds"], "incomplete measurements")
                    rows.append(dict(cpus=n, buffer=buf, mode=mode,
                                     median_ns=statistics.median(s["elapsed_ns"] for s in samples),
                                     local_calls=[s["local_wall"] for s in samples],
                                     services=[s["services"] for s in samples]))
        runs[arch] = dict(disk=meta["disk"], apps=meta["apps"],
                          summary=digest(path / "summary.json"), rows=rows)
    check(set(runs) == set(MACHINES), "incomplete platform set")
    image, source, cpus, modes, rounds = signature
    return dict(image=image, source=source, cpus=cpus, modes=modes, rounds=rounds, platforms=runs)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("folders", nargs="+", type=Path)
    print(json.dumps(matrix(p.parse_args().folders), indent=2, sort_keys=True))
