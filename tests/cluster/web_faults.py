#!/usr/bin/env python3
"""Replay independently recorded Nginx movement receipt interruptions."""
from collections import Counter
import re


def require(ok, context):
    if not ok:
        raise RuntimeError(f"incomplete migration fault evidence: {context}")


def verify(a, b):
    moves = []
    dependencies = {}
    for node, data in ((1, a), (2, b)):
        pending = {}
        for line_no, line in enumerate(data.splitlines(), 1):
            if m := re.search(rb"GLENDA:MOVE (UNKNOWN|reconciled) node=(\d+) method=(\d+) op=(\d+:\d+)", line):
                state, where, method, op = m.groups()
                require(int(where) == node, line)
                key = (method.decode(), op.decode())
                if state == b"UNKNOWN":
                    require(key not in pending, line)
                    pending[key] = line_no
                else:
                    require(key in pending, line)
                    moves.append([node, *key, pending.pop(key), line_no])
            elif m := re.search(rb"GLENDA:MOVE inspect-start node=2 op=(\d+:\d+) generation=2 known=true started=true", line):
                key = ("0522", m[1].decode())
                require(node == 2 and key in pending, line)
                moves.append([node, *key, pending.pop(key), line_no])
            elif m := re.search(rb"GLENDA:WEB receipt node=(\d+) tid=(\d+) step=(prepare|commit) op=(\d+:\d+) (UNKNOWN|reconciled)", line):
                where, tid, step, op, status = m.groups()
                require(int(where) == node, line)
                key = node, int(tid), op.decode()
                dependencies.setdefault(key, []).append((step.decode(), status.decode(), line_no))
        require(not pending, pending)
    seen = Counter((node, method) for node, method, *_ in moves)
    for node, method in ((1, "52"), (2, "50"), (2, "51"), (2, "53"), (2, "0522")):
        require(seen[node, method] == 4, seen)
    for node, method in ((1, "7"), (2, "7"), (2, "60"), (1, "61")):
        require(seen[node, method] > 0, seen)
    plans = {tid: op for (node, tid, op) in dependencies if node == 2}
    require(set(plans) == {2, 3, 4, 5} and len(set(plans.values())) == 4, plans)
    require(len(dependencies) == 5 and (1, 5, plans[5]) in dependencies, dependencies)
    for _, group in dependencies.items():
        require([(s, t) for s, t, _ in group] ==
                [(s, t) for s in ("prepare", "commit") for t in ("UNKNOWN", "reconciled")], group)
    for method in ("50", "51", "52", "53", "0522"):
        require({op for _, m, op, *_ in moves if m == method} == set(plans.values()), method)
    resumed = re.findall(rb"GLENDA:WEB resumed pid=([23]) tid=(\d+) runGen=2\b", b)
    require(resumed == [(b"3", b"4"), (b"3", b"5"), (b"3", b"3"), (b"2", b"2")], resumed)
    require(a.count(b"GLENDA:MOVE source retired without exit") == 4 and
            b.count(b"GLENDA:MOVE activated node=2 runGen=2") == 4, "activation count")
    return {"control": moves, "dependencies": [[*k, [line for _, _, line in group]]
                                              for k, group in sorted(dependencies.items())]}


if __name__ == "__main__":
    import argparse
    import json
    from pathlib import Path
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folders", type=Path, nargs="+")
    args = parser.parse_args()
    for folder in args.folders:
        report = verify(*(folder.joinpath(f"fresh-{i}.log").read_bytes() for i in (1, 2)))
        require(report == json.loads((folder/"membership.json").read_bytes())["interruptions"], folder)
        print(folder, len(report["control"]), len(report["dependencies"]))
