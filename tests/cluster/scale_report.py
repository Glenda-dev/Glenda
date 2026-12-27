#!/usr/bin/env python3
"""Compare native handle aliases, wire traffic and serial timing on the same build."""
import argparse
from itertools import product
import json
from pathlib import Path
import re

import evidence
from evidence import require
from move_report import one, replay as replay_move
from serial_clock import events


SIZES = {7: 96, 50: 180, 51: 156, 52: 140, 53: 140, 60: 164, 61: 124}
SOURCE = {
    "prepared": b"GLENDA:APP prepared pid=2 tid=2 mobile=true stopped=false",
    "pending": b"GLENDA:APP drain pid=2 request=2 pending=1",
    "settled": b"GLENDA:APP settled pid=2 request=2 status=-20",
    "delivered": b"GLENDA:APP delivered pid=2 request=2 bytes=20480",
    "stop": b"GLENDA:APP stopped pid=2 tid=2 pc=0x1f020 outstanding=0",
    "decide": b"GLENDA:MOVE decided runGen=2 owner=2",
    "retire": b"GLENDA:APP retired pid=2 exit=false",
}
TARGET = {
    "staged": b"GLENDA:MOVE staged stopped node=2",
    "released": b"GLENDA:APP resumed pid=2 tid=2 runGen=2 window=2",
    "switch": b"GLENDA:APP dispatch pid=2 tid=2 pc=0x1f020",
    "continued": b"GLENDA:APP continued pid=2 tid=2 runGen=2",
    "exit": b"GLENDA:PROCESS exit pid=2 status=0",
}


def timing(a, b, clocks):
    require(set(clocks) == {"1", "2"}, "wrong observed nodes")
    t = events(a, clocks["1"], SOURCE) | events(b, clocks["2"], TARGET)
    drained = max(t["settled"], t["delivered"])
    require(t["prepared"] < t["pending"] < min(t["settled"], t["delivered"])
            and drained < t["stop"] < t["staged"] < t["decide"] < t["released"] <= t["switch"]
            <= t["continued"] <= t["exit"] and t["released"] < t["retire"], "invalid serial ordering")
    return dict(launch_to_pending=t["pending"] - t["prepared"],
                ipc_receipt=t["settled"] - t["pending"], output=t["delivered"] - t["pending"],
                after_drain_to_stop=t["stop"] - drained, pending_to_stop=t["stop"] - t["pending"],
                stop_to_stage=t["staged"] - t["stop"], stop_to_release=t["released"] - t["stop"],
                stop_to_dispatch=t["switch"] - t["stop"], stop_to_user_effect=t["continued"] - t["stop"],
                stop_to_retire=t["retire"] - t["stop"], pending_to_retire=t["retire"] - t["pending"])


def traffic(data, node, expected):
    n, count, size, records = map(int, one(data, rb"GLENDA:MOVE traffic node=(\d+) commands=(\d+) "
                                         rb"command_bytes=(\d+) record_bytes=(\d+)"))
    counts = {}
    required = {7, 50, 51, 53, 60} if node == 1 else {7, 52, 61}
    for values in re.findall(rb"GLENDA:MOVE sent node=(\d+) method=(\d+) count=(\d+)", data):
        origin, method, calls = map(int, values)
        require(origin == n and method in required and method not in counts and calls > 0,
                "unrecognized or duplicate control traffic")
        counts[method] = calls
    require(n == node and records == expected and set(counts) == required and sum(counts.values()) == count
            and sum(SIZES[m] * c for m, c in counts.items()) == size, "wrong command or record bytes")
    # Two maps. One dropped reply per method also exercises the same Op.
    require(all(c >= (3 if m in (60, 61) else 2) for m, c in counts.items()), "missing retry")
    return dict(commands=count, command_bytes=size, records=records, methods=counts)


def handles(data, node, count, boots):
    n, total, seal, install = one(data, rb"GLENDA:HANDLES installed node=(\d+) aliases=(\d+) "
                                rb"fixed=3 digest=([a-f0-9]{64}) elapsed_ns=(\d+)")
    origin, source, target, slots, digest, cut = one(
        data, rb"GLENDA:HANDLES cut node=(\d+) from=(\d+) to=(\d+) total=(\d+) digest=([a-f0-9]{64}) elapsed_ns=(\d+)")
    require(int(n) == int(origin) == node and int(total) == count and int(slots) == count + 3
            and [int(source), int(target)] == boots[:2] and seal == digest and int(seal, 16) != 0,
            "wrong peer, handle table or cut")
    binds = {}
    for origin, protocol, cost in re.findall(rb"GLENDA:HANDLES bind node=(\d+) protocol=(\d+) elapsed_ns=(\d+)", data):
        key = int(protocol)
        require(int(origin) == node and key not in binds, "unexpected new binding")
        binds[key] = int(cost)
    require(set(binds) == ({1, 2, 3, 4} if node == 1 else {3, 4}), "missing binding")
    return dict(digest=seal.decode(), install_ns=int(install), cut_ns=int(cut), initial_bind_ns=binds)


def replay(folder):
    meta = json.loads((folder / "membership.json").read_bytes())
    private = "copied" in meta["application"]
    row = replay_move(folder, private)
    count = meta["fs_handles"]
    build = evidence.check_inputs(meta["build"])
    require(type(count) is int and count in (1, 100000) and build["revision"]
            and row["variant"] == "move-claim" and row["mode"] in (1, 2), "unexpected scale deployment")
    a, b = [(folder / f"fresh-{n}.log").read_bytes() for n in (1, 2)]
    number, aliases, lookup = map(int, one(a, rb"GLENDA:HANDLES resolve fs=(\d+) aliases=(\d+) elapsed_ns=(\d+)"))
    require(aliases == count and number == ((count - 1) << 32 | 42) and b"GLENDA:HANDLES resolve" not in b,
            "last provisioned handle was not used exactly once")
    table = [handles(raw, i, count, row["boots"]) for i, raw in enumerate((a, b), 1)]
    require(table[0]["digest"] == table[1]["digest"], "different handle tables")
    size = row["context_bytes"] + 136 * 2 + row.get("fragment_bytes", 0)
    row.update(build=build, qemu=meta["qemu"], private=private, fs_handles=count, lookup_ns=lookup, number=number,
               tables=table, traffic=[traffic(a, 1, size), traffic(b, 2, 0)],
               host_serial_ns=timing(a, b, meta["serial_clock"]))
    return row


def matrix(rows):
    keys = set(product(evidence.ISAS, (1, 2), (1, 100000), (False, True)))
    require(len(rows) == len(keys) and {(r["arch"], r["mode"], r["fs_handles"], r["private"]) for r in rows} == keys,
            "missing or repeated trial")
    require(all(row["build"] == rows[0]["build"] and row["kernel"] == rows[0]["kernel"] for row in rows)
            and len({r["app"] for r in rows}) == len(rows), "mixed builds or reused backing identities")
    for isa in evidence.ISAS:
        require(len({r["image"] for r in rows if r["arch"] == isa}) == 1, "different application builds")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--matrix", action="store_true")
    parser.add_argument("folders", nargs="+", type=Path)
    args = parser.parse_args()
    result = [replay(path) for path in sorted(args.folders)]
    if args.matrix:
        matrix(result)
    print(json.dumps(result, indent=2))
