#!/usr/bin/env python3
"""Replay independently recorded Nginx movement receipt interruptions."""
from collections import Counter
import re


def require(ok, context):
    if not ok:
        raise RuntimeError(f"incomplete migration fault evidence: {context}")


def receipts(a, b):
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
    return moves, dependencies


def verify(a, b):
    moves, dependencies = receipts(a, b)
    seen = Counter((node, method) for node, method, *_ in moves)
    for node, method in ((1, "52"), (2, "50"), (2, "51"), (2, "53"), (2, "0522")):
        require(seen[node, method] == 4, seen)
    for node, method in ((1, "7"), (2, "7"), (2, "60"), (1, "61")):
        require(seen[node, method] > 0, seen)
    plans = {tid: op for (node, tid, op) in dependencies if node == 2}
    require(set(plans) == {2, 3, 4, 5} and len(set(plans.values())) == 4, plans)
    require(len(dependencies) == 5 and (1, 5, plans[5]) in dependencies, dependencies)
    for group in dependencies.values():
        require([(s, t) for s, t, _ in group] ==
                [(s, t) for s in ("prepare", "commit") for t in ("UNKNOWN", "reconciled")], group)
    for method in ("50", "51", "52", "53", "0522"):
        require({op for _, m, op, *_ in moves if m == method} == set(plans.values()), method)
    for node in (1, 2):
        require({op for n, m, op, *_ in moves if m == "7" and node == n} == set(plans.values()),
                "incomplete thread queries")
    require({op for _, m, op, *_ in moves if m == "60"} ==
            {op for _, m, op, *_ in moves if m == "61"}, "different map operations")
    require(b"getrlimit(RLIMIT_NOFILE): 192:192" in a, "web descriptor bound")
    held = re.findall(rb"GLENDA:WEB held tid=(\d+) serial=(\d+) method=70 generation=1", b)
    routed = re.findall(rb"GLENDA:WEB routed tid=(\d+) serial=(\d+) method=71 generation=2", b)
    require(held and held == routed and len(held) == len(set(held)), "changed wait generations")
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
    parser.add_argument("--matrix", action="store_true", help="four architectures, F9 and F12 on TLS")
    args = parser.parse_args()
    from web_report import replay

    trials = []
    for folder in args.folders:
        base = replay(folder)
        phase = Path(json.loads((folder / "membership.json").read_bytes())["nginx"]["trace"]).name.removesuffix("-evacuation.jsonl")
        report = verify(*(folder.joinpath(f"{phase}-{i}.log").read_bytes() for i in (1, 2)))
        require(report == json.loads((folder/"membership.json").read_bytes())["interruptions"], folder)
        keys = ("trial", "arch", "method", "profile", "progress", "tasks", "again", "response_bytes", "input_sha256")
        trials.append({**{key: base[key] for key in keys}, **report})
    if args.matrix:
        expected = {(a,m,0) for a in ("x86_64","aarch64","riscv64","loongarch64") for m in (9,12)}
        require(len(trials) == 8 and {(t["arch"], t["method"], t["profile"]) for t in trials} == expected, "trial matrix")
    print(json.dumps(trials, sort_keys=True, separators=(",", ":")))
