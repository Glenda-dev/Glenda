#!/usr/bin/env python3
"""Replay pure Native movement, including uncertain receipts, placement and RDMA modes."""
import argparse
from collections import Counter
from itertools import product
import json
from pathlib import Path
import re

import evidence
from evidence import require
from web_faults import receipts

VARIANTS = ("move", "move-claim", "move-queued")
EXTENSION = {"aarch64": 520, "loongarch64": 272, "riscv64": 264}
REGIONS = [(0x3600000, 2359296), (0x4000000, 16777216)]


def one(log, pattern):
    rows = re.findall(pattern, log)
    require(len(rows) == 1, f"expected exactly one {pattern!r}")
    return rows[0]


def check_moves(a, b, boot):
    rows, additional = receipts(a, b)
    wanted = [(1, "7"), (1, "52"), (1, "61"), (2, "7"), (2, "50"), (2, "51"),
              (2, "53"), (2, "60"), (2, "0522")]
    require(not additional and sorted((n, method) for n, method, *_ in rows) == sorted(wanted),
            "incomplete movement interruptions")
    ops = {}
    for _, method, op, lost, recovered in rows:
        role = "mapping" if method in ("60", "61") else "thread"
        require(ops.setdefault(role, op) == op and op.startswith(f"{boot}:")
                and lost < recovered, "wrong operation during replay")
    require(ops["mapping"] != ops["thread"], "mapping aliases movement operation")
    return ops


def check_port(a, b, boot, variant):
    epoch, serial = one(a, rb"AsyncFile discard accepted receipt epoch=(\d+) serial=(\d+)")
    read_epoch, read_serial, mode = one(b, rb"AsyncFile one read epoch=(\d+) serial=(\d+) requested=65536 prefix=20480 mode=([123])")
    require((epoch, serial) == (read_epoch, read_serial)
            and b.count(b"AsyncFile one read") == 1 and b"ext4 file=/input bytes=20480 volume-node=3" in b,
            "duplicate, misplaced or different AsyncFile operation")
    dropped = one(a, rb"Port discard Take receipt epoch=(\d+) serial=(\d+) claim=1")
    require(one(a, rb"Port recover Take epoch=(\d+) serial=(\d+) claim=1") == dropped
            and a.count(b"Port consumer drained handle=43 claim=1 queued=1") == 1, "old claim recovery")
    owner = a if variant == "move" else b
    ack = b"Port acknowledged handle=44 claim=2 queued=0 claimed=0"
    require((a+b).count(ack) == owner.count(ack) == 1, "wrong Port acknowledgement")
    lost = re.findall(rb"GLENDA:PORT UNKNOWN node=(\d+) method=(\d+) op=(\d+):(\d+)", a+b)
    if variant == "move":
        require(not lost and b"GLENDA:PORT frozen" not in a, "unexpected Port transfer")
    else:
        inventory = b"P=1 R=0 " + (b"Q=1 L=0 claim=0" if variant == "move-queued" else b"Q=0 L=1 claim=2")
        require(a.count(b"GLENDA:PORT frozen " + inventory) == 1
                and b.count(b"GLENDA:PORT active generation=2 " + inventory) == 1,
                "Port state changed during transfer")
        require(Counter((int(n), int(m)) for n, m, *_ in lost) ==
                Counter([(1, 7), (1, 24)] + [(2, m) for m in (20, 21, 22, 23, 70, 71)]),
                "missing Port interruption")
        groups = {}
        for _, method, epoch, serial in lost:
            role = "wait" if int(method) in (70, 71) else "owner"
            require(int(epoch) == boot and groups.setdefault(role, serial) == serial,
                    "changed Port operation")
        require(groups["owner"] != groups["wait"], "aliased Port operations")
        if variant == "move-claim":
            claim = one(a, rb"Port claimed handle=44 serial=(\d+) claim=2")
            require(one(b, rb"Port recover Take epoch=\d+ serial=(\d+) claim=2") == claim,
                    "lost in-flight claim")
        else:
            require(b"Port claimed handle=44" not in a and b.count(b"Port claimed handle=44") == 1,
                    "queued record consumed twice")
    return int(mode)


def replay(folder, private=False, holds=False):
    info = evidence.replay(folder, private=private)
    meta = json.loads((folder / "membership.json").read_bytes())
    arch, workload = info["arch"], meta["workload"]
    require(workload in VARIANTS and len(meta["boots"]) == 1, "wrong trial type")
    a, b = [(folder / f"fresh-{n}.log").read_bytes() for n in (1, 2)]
    boot, target = info["boots"][:2]
    identity = rb"GLENDA:APP local epoch=(\d+) cpu=(\d+) ext=(\d+) digest=([a-f0-9]+)"
    image = one(a, identity)
    ext = int(image[2])
    require(image == one(b, identity) and int(image[1]) == evidence.ISAS[arch]
            and ext > 0 and ext == EXTENSION.get(arch, ext), "image, ISA or extension mismatch")
    size = int(one(a, rb"GLENDA:MOVE stopped node=1 runGen=1 context=(\d+) bytes"))
    require(size == 536 + ext, "wrong native context size")
    for n, data in enumerate((a, b), 1):
        marker = f"GLENDA:MOVE prepared node={n} sourceBoot={boot} targetBoot={target} regions=2".encode()
        require(data.count(marker) == 1, "wrong movement participants")
        if private:
            continue
        maps = re.findall(rb"GLENDA:APP joined node=(\d+) va=(0x[0-9a-f]+) bytes=(\d+) manager=(\d+)", data)
        require([(int(i), int(addr, 16), int(length), int(owner)) for i, addr, length, owner in maps] ==
                [(n, addr, length, boot) for addr, length in REGIONS], "different addresses or manager")
    ops = check_moves(a, b, boot)
    mode = check_port(a, b, boot, workload)
    require(info["profile"] == int(mode != 1), "wrong transfer profile")
    # The initial vector exercises one READ and one WRITE on each directed
    # business lane. Require an additional completion for this file operation.
    final = meta["rxe"]["fresh"]["phases"]["final"]
    require(a.count(b"GLENDA:APP stopped pid=2 tid=2 pc=0x1f020 outstanding=0") == 1
            and a.count(b"GLENDA:MOVE decided runGen=2 owner=2") == 1
            and a.count(b"GLENDA:APP retired pid=2 exit=false") == 1
            and b"GLENDA:PROCESS exit pid=2" not in a and b.count(b"GLENDA:APP resumed pid=2") == 1
            and b"GLENDA:APP resumed pid=2 tid=2 runGen=2 window=2" in b
            and b.count(b"GLENDA:MOVE activated node=2 runGen=2") == 1
            and b.count(b"GLENDA:PROCESS exit pid=2 ") == b.count(b"GLENDA:PROCESS exit pid=2 status=0 ") == 1
            and b.count(b"GLENDA:APP verified status=0") == 1, "invalid execution or exit count")
    if private:
        import private_memory
        app = private_memory.verify(a, b, workload, mode, holds)
        require(all(row["op"][0] == boot for row in app["regions"]), "different private source boot")
        private_memory.check_lanes(final, mode, app["fragments"])
    else:
        lane = final["2"]["lanes"]["1.1"]
        require((lane["write"], lane["read"]) == {1: (0, 0), 2: (2, 1), 3: (1, 2)}[mode],
                "missing or unexpected RDMA file completion")
        app = dict(variant=workload, pid=2, tid=2, run_gen=2, mode=mode, mapped=sum(n for _, n in REGIONS),
                   ranges=len(REGIONS), exits=1, reads=1)
    require(app == meta["application"], "application report changed")
    pause = int(one(a, rb"GLENDA:MOVE source retired without exit elapsed_ns=(\d+)"))
    row = dict(**app, arch=arch, kernel=info["kernel"], profile=info["profile"], image=image[3].decode(),
                boots=info["boots"], app=info["fabric"]["app"], operations=ops, freeze_to_retire_ns=pause,
                context_bytes=size, extension_bytes=ext, cq=info["fabric"]["totals"]["2"]["cq"],
                inputs=evidence.digest(json.dumps(info["receipts"], sort_keys=True).encode()))
    if private:
        row.update(qemu=info["qemu"], adapter_cq={n: v["cq"] for n, v in info["fabric"]["totals"].items()},
                   fragment_bytes=app["copied"] + 76 * app["fragments"])
        if "build" in meta or holds:
            row["build"] = evidence.check_inputs(meta["build"])
    return row


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("folders", nargs="+", type=Path)
    cli.add_argument("--matrix", action="store_true")
    cli.add_argument("--private-memory", action="store_true", help="verify exclusive GMG1 backing copies and no application BAR")
    cli.add_argument("--private-holds", action="store_true", help="require source admission and target cursor refusals")
    opts = cli.parse_args()
    if opts.private_holds and not opts.private_memory:
        cli.error("--private-holds requires --private-memory")
    rows = [replay(folder, opts.private_memory, opts.private_holds) for folder in sorted(opts.folders)]
    if opts.matrix:
        keys = (set(product(evidence.ISAS, ("move-claim",), (2, 3))) if opts.private_holds
                else set(product(evidence.ISAS, VARIANTS, (1, 2, 3))))
        require(len(rows) == len(keys) and {(r["arch"], r["variant"], r["mode"]) for r in rows} == keys,
                "missing or repeated Native trial")
        require(len({r["kernel"] for r in rows}) == 1 and len({r["app"] for r in rows}) == len(rows),
                "mixed kernels or reused application backing")
        require(all(r.get("build") == rows[0].get("build") for r in rows), "mixed build inputs")
    print(json.dumps(rows, indent=2))
