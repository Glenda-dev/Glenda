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


def gaps(points, pause, resume):
    require(len(points) > 1 and points == sorted(points) and pause <= resume, "bad time series")
    raw, adjusted = [], []
    for left, right in zip(points, points[1:]):
        overlap = max(0, min(right, resume) - max(left, pause))
        raw.append(right - left)
        adjusted.append(right - left - overlap)
    return dict(samples=len(points), raw_ns=max(raw), adjusted_ns=max(adjusted),
                intentional_ns=resume - pause)


def progress(events):
    pause, resume = events[3]["paused_ns"], events[9]["reading_ns"]
    require(events[2]["client_ns"] <= pause <= events[3]["client_ns"] and
            events[8]["client_ns"] <= resume <= events[9]["client_ns"], "active pause")
    original = [pause, events[9]["client_ns"]]
    for index in (6, 10, 12, 15):
        row = events[index]
        left, offset = events[index - 1]["client_ns"], 4097 if index == 10 else 0
        for stamp, end in row["progress"]:
            require(left <= stamp <= row["client_ns"] and 0 < end - offset <= 4096, "read progress")
            if row["connection"] == "original":
                original.append(stamp)
            left, offset = stamp, end
        require(offset == row["length"], "short body")
    return gaps(original, pause, resume)


def paired(a, b, events, base):
    tags = [b"Images before and after stage rolled back", b"Signals before and after action verified once",
            b"SCM_RIGHTS send recv before after one fd", b"GLENDA:FORK ",
            b"GLENDA:CUT TLS pre=EINTR post=reconciled tid=4", b"GLENDA:CUT TLS pre=EINTR post=reconciled tid=5"]
    require(all(a.count(k) == 1 and k not in b for k in tags), "startup interruption counts")
    require([a.index(k) for k in tags] == sorted(a.index(k) for k in tags), "startup order")
    byte_counts = Counter()
    for node, log in enumerate((a, b), 1):
        seen = set()
        for m in re.finditer(rb"GLENDA:COPY (to-user|from-user) node=(\d+) ticket=(\d+) tid=(\d+) h=(\d+) method=(\d+) bytes=(\d+)(?: accepted=(\d+) errno=(\d+))?", log):
            direction, where, ticket, tid, h, method, n, accepted, errno = m.groups()
            require(int(where) == node and ticket not in seen and int(n) > 0, "copy ticket")
            seen.add(ticket)
            key = "F" if h == b"5" else "S"
            require(h in (b"5", b"9"), "unknown copy provider")
            key += method.decode()
            byte_counts[direction.decode() + "_" + key] += int(n)
            if direction == b"from-user":
                require(accepted and errno and int(accepted) <= int(n), "copy prefix")
                byte_counts["accepted_" + key] += int(accepted)
                if method == b"11":
                    byte_counts["iov_gather"] += int(n)
    staged = sum(map(int, re.findall(rb"GLENDA:COPY file-to-buffer method=12 object=\d+ offset=\d+ bytes=(\d+)", b)))
    body = base["response_bytes"]
    if base["method"] == 12:
        require(staged == body and not byte_counts["to-user_F9"], "sendfile buffer accounting")
    else:
        require(not staged and byte_counts["to-user_F9"] == body, "pread buffer accounting")
    byte_counts["file_to_provider"] = staged if staged else body
    byte_counts["tcp_attempted"] = sum(map(int, re.findall(rb"GLENDA:WEB tcp=\d+ object=\d+ prior=\d+ attempted=(\d+)", b)))
    byte_counts["tcp_accepted"] = sum(base["tcp_bytes"].values())
    require(byte_counts["tcp_attempted"] >= byte_counts["tcp_accepted"] > body, "TCP bytes")
    require(byte_counts["tcp_accepted"] == byte_counts["accepted_F11"] +
            byte_counts["accepted_S9"] + staged, "TCP/file accounting mismatch")
    return dict(client_gap=progress(events), copied_bytes=dict(byte_counts),
                wait_registrations=base["wait_registrations"], qemu=base["qemu"])


if __name__ == "__main__":
    import argparse
    import json
    from pathlib import Path
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folders", type=Path, nargs="+")
    parser.add_argument("--matrix", action="store_true", help="four ISA, F9 and F12 on TLS or, with --paired, TLS/F9 and RC/F12")
    parser.add_argument("--paired", action="store_true", help="require startup cuts, copy counters and read progress")
    args = parser.parse_args()
    from web_report import replay

    trials = []
    for folder in args.folders:
        base = replay(folder)
        phase = Path(json.loads((folder / "membership.json").read_bytes())["nginx"]["trace"]).name.removesuffix("-evacuation.jsonl")
        report = verify(*(folder.joinpath(f"{phase}-{i}.log").read_bytes() for i in (1, 2)))
        require(report == json.loads((folder/"membership.json").read_bytes())["interruptions"], folder)
        if args.paired:
            a, b = (folder.joinpath(f"{phase}-{i}.log").read_bytes() for i in (1, 2))
            meta = json.loads((folder / "membership.json").read_bytes())
            require(phase == "fresh" and meta["nginx"]["threads"] == [4, 5], "wrong workload")
            require(meta.get("cpus_per_vm", 1) == 1 and all(b" 1 CPU(s)" in (folder / f"{phase}-{i}.log").read_bytes() for i in (1, 2, 3)),
                    "unexpected CPU count")
            report.update(paired(a, b, meta["nginx"]["events"], base))
            report.update(esp=meta["esp"][phase], cpus_per_vm=1, worker_pool=2, emulated=True,
                          requests=4, blocks_sha256=meta["nginx"]["blocks_sha256"],
                          volume_sha256=meta["nginx"]["volume_sha256"])
        keys = ("trial", "arch", "method", "profile", "progress", "tasks", "again", "response_bytes", "input_sha256")
        trials.append({**{key: base[key] for key in keys}, **report})
    if args.matrix:
        expected = {(a,m,0) for a in ("x86_64","aarch64","riscv64","loongarch64") for m in (9,12)}
        if args.paired:
            expected = {(a, 9 if p == 0 else 12, p) for a, _, _ in expected for p in (0, 1)}
        require(len(trials) == 8 and {(t["arch"], t["method"], t["profile"]) for t in trials} == expected, "trial matrix")
    print(json.dumps(trials, sort_keys=True, separators=(",", ":")))
