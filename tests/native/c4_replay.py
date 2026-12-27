#!/usr/bin/env python3
"""Require same-waiter races in addition to the original three-node pairs audit."""
import argparse
import json
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]/"cluster"))
import control_report
from evidence import require
import pairs


def check(folder):
    report = control_report.verify(folder)
    require(report["workload"] == "pairs" and "competition" in report["outcome"], "missing C4 proof")
    phase = "recovered" if "recovered" in report["boots"] else "fresh"
    logs = {n: (folder/f"{phase}-{n}.log").read_bytes() for n in (1, 2, 3)}
    online = {n: {"boot": boot} for n, boot in enumerate(report["boots"][phase], 1)}
    rejected = []

    def reject(name, trial):
        try:
            result = pairs.verify(trial, online, report["profile"])
            require("competition" in result, "missing C4 proof")
        except ValueError:
            rejected.append(name)
        else:
            raise RuntimeError(f"accepted {name} in {folder}")

    for label, node, old, new in (
        ("early-result", 1, b"x=6 y=6 events=0", b"x=6 y=6 events=1"),
        ("absent-contender", 1, b"x=6 y=6 events=0", b"x=6 y=5 events=0"),
        ("old-route", 1, b"old=denied", b"old=allowed"),
        ("duplicate", 1, b"dispatch=1", b"dispatch=2"),
        ("changed-timeout", 1, b"result=-1 errno=110", b"result=0 errno=0"),
        ("lost-cancel", 1, b"outcome=-13", b"outcome=0"),
        ("lost-wake", 2, b"first=wake winner=3", b"first=wake winner=4"),
        ("reset-deadline", 3, b"deadline=5", b"deadline=10"),
        ("replayed-wrong-decision", 3, b"replay=72,73", b"replay=72,72"),
    ):
        require(old in logs[node], label)
        reject(label, {**logs, node: logs[node].replace(old, new, 1)})
    reject("old-format", {n: re.sub(rb"GLENDA:C4 [^\r\n]*", b"", data) for n, data in logs.items()})
    report["rejected"] = rejected
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folders", type=Path, nargs="+")
    parser.add_argument("--matrix", action="store_true")
    args = parser.parse_args()
    trials = [check(p) for p in sorted(args.folders)]
    print(json.dumps(control_report.combine(trials, "pairs") if args.matrix else trials, indent=2))
