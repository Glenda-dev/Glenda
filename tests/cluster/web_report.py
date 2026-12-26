#!/usr/bin/env python3
"""Independently replay an evacuation trial from the saved guest and client logs."""
import argparse
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path
import re

from web_trace import check
from web_layout import verify as verify_layout


def require(ok, text):
    if not ok:
        raise ValueError(text)


def digest(data):
    return sha256(data).hexdigest()


def verify_barrier(evidence, b, barrier=True):
    require(not barrier or evidence["barrier"], "no controlled overlap")
    if proof := evidence["barrier"]:
        match, = [v for v in evidence["matches"] if v["task"] == proof["task"]]
        detail = f"peer=2 pid=3 tid=4 run=2 F{evidence['io']['method']} fd={match['fd']}".encode()
        for stage in ("begin", "end"):
            marker = b"GLENDA:WEB overlap " + stage.encode() + b" " + detail
            require(marker in b.splitlines()[proof[stage+"_B"] - 1], "wrong observation carrier or fd")
        for query in proof["progress"]:
            tag = f"GLENDA:NGINX registered peer=1 tid=3 epoch={query['epoch']} serial={query['serial']} ".encode()
            require(b.count(tag) == 1 and tag in b"\n".join(b.splitlines()[:query["line_B"]-1])
                    and 1 << 54 < query["rpc"] < 2 << 54, "unregistered observation")


def replay(folder, barrier=True):
    meta = json.loads((folder / "membership.json").read_bytes())
    web = meta["nginx"]
    sendfile = web["sendfile"]
    require(meta["workload"] == "nginx", "wrong experiment")
    phase = Path(web["trace"]).name.removesuffix("-evacuation.jsonl")
    raw = {f"{phase}-{i}.log": (folder / f"{phase}-{i}.log").read_bytes() for i in (1, 2, 3)}
    a, b, c = raw.values()
    raw["membership.json"] = (folder / "membership.json").read_bytes()
    raw["e2fsck.log"] = (folder / "e2fsck.log").read_bytes()
    trace = Path(web["trace"]).name
    raw[trace] = (folder / trace).read_bytes()
    require(b"Pass 5:" in raw["e2fsck.log"], "missing postflight")
    evidence = check(a, b, sendfile, True)
    verify_barrier(evidence, b, barrier)
    events = [json.loads(line) for line in raw[trace].splitlines()]
    require(events == web["events"] and len({e["run"] for e in events}) == 1, "client log mismatch")
    blocks = bytes(i % 251 for i in range(262181))
    index = (Path(__file__).resolve().parents[1] / "native/nginx/index.html").read_bytes()
    stages = ("begin handshake request prefix handshake request response in_flight "
              "supervisor resumed response request response handshake request response client_checked")
    stamps = [e["client_ns"] for e in events]
    pause = {}
    labels = [e["stage"] for e in events]
    if not barrier and "prefix" not in labels:
        stages = stages.replace("prefix ", "").replace("resumed ", "")
    require(stages.split() == labels and stamps == sorted(stamps),
            "missing client interval or extra request")
    if "prefix" in labels:
        require(events[3]["length"] == 4096 and events[3]["sha256"] == digest(blocks[:4096])
                and events[9]["offset"] == 4096, "bad pause position")
        pause = dict(read_pause=stamps[9]-stamps[3], resume_to_end=stamps[10]-stamps[9])
    cut = labels.index("in_flight")
    require(events[cut]["remaining"] == len(blocks)-4096 and events[cut]["received"] == 4096,
            "not pending")
    requests = [e["client_ns"] for e in events if e["stage"] == "request"]
    replies = [e["client_ns"] for e in events if e["stage"] == "response"]
    require(events[0]["sendfile_requested"] == sendfile and events[0]["file_sha256"] == digest(blocks),
            "client configuration mismatch")
    rows = [(e["connection"], e["status"], e["length"], e["sha256"])
            for e in events if e["stage"] == "response"]
    wanted = [("concurrent", 206, blocks[501:66038]), ("original", 200, blocks),
              ("original", 200, index), ("new", 206, blocks[65529:])]
    require(rows == [(k, n, len(x), digest(x)) for k, n, x in wanted], "response contents")
    shots = [e for e in events if e["stage"] == "handshake"]
    sockets = re.findall(rb"GLENDA:NGINX accept pid=3 tid=3 tcp=(\d+) fd=\d+ peer=(\S+)", b)
    require(len(sockets) == len(shots) == 3 and len({v[0] for v in sockets}) == 3, "socket count")
    for (_, remote), shot in zip(sockets, shots):
        require(remote.decode() == "%s:%d" % tuple(shot["local"]), "replacement connection")
    ack, = [e["acknowledgement"] for e in events if e["stage"] == "supervisor"]
    require(ack["stage"] == "A_off" and ack["B_active"] and ack["C_active"]
            and stamps[cut] <= ack["source_stop_ns"] <= stamps[cut+1], "cut outside request")
    tcp, obj = ack["socket_object"]
    require(tcp == int(sockets[0][0]) and ack["source_status"] is not None and
            ack["proxy_status"] is not None and ack["run"] == shots[0]["run"] and
            all(ack[k] for k in ("guest_stopped", "proxy_stopped", "original_pending")),
            "shutdown evidence")
    require(a.count(b"GLENDA:FORK ") == 1 and b"GLENDA:FORK " not in b and
            b"GLENDA:WEB ready-to-stop node=1" in a and b"GLENDA:REVIEW gate=" in a and
            b"GLENDA:HANDOFF C writer=B volume=42 mount=8" in c, "review or worker evidence")
    require(not re.search(rb"native fault|GLENDA:NODE failure|GLENDA:PROCESS exit|GLENDA:WEB uncertain", a+b+c), "fault")
    marker = f"GLENDA:WEB released tcp={tcp} object={obj} submitted={ack['submitted']} peer=A-disconnected".encode()
    require(b.count(marker) == 1, "release receipt")
    before, after = b.split(marker)
    require(b"GLENDA:HANDOFF B A-disconnected ext4" in before, "unconfirmed old writer")
    prefixes = rb"GLENDA:WEB tcp=(\d+) object=(\d+) prior=(\d+) attempted=(\d+) prefix=(\d+)"
    sent = Counter()
    short = 0
    for part in (before, after):
        for values in re.findall(prefixes, part):
            flow, key, pos, count, n = map(int, values)
            require(pos == sent[flow] and 0 <= n <= count, "wire prefix mismatch")
            require(flow != tcp or key == obj, "socket object replaced")
            sent[flow] += n
            short += n < count
        if part is before:
            require(sent[tcp] == ack["submitted"] and 4096 <= sent[tcp] <= 65536, "unexpected cut")
    require(sent[tcp] > len(blocks) + len(index), "old connection did not continue")
    method = b"12" if sendfile else b"9"
    op = rb"GLENDA:NGINX F"+method+rb" pid=3 tid=([45]) fd=\d+ object=(\d+) inode=(\d+) offset=(\d+) bytes=(\d+)(?: tcp=(\d+))? errno=(\d+)"
    extents, owners = {}, {}
    retries, progress = 0, 0
    for tid, ref, inode, offset, n, flow, code in re.findall(op, b):
        pos, length, err = map(int, (offset, n, code))
        start, last = extents.get(ref, (pos, pos))
        require(owners.setdefault(ref, (inode, flow)) == (inode, flow) and pos == last,
                "file object or offset changed")
        require((err == 0 and length > 0) or (err == 11 and length == 0), "invalid prefix")
        retries += err == 11
        progress += err == 0
        extents[ref] = (start, last+length)
    require(sorted(extents.values()) == sorted([(501, 66038), (0, len(blocks)),
                                                (0, len(index)), (65529, len(blocks))]), "extent mismatch")
    require(web["prefix"] == sum(x[2] for x in rows) and progress == web["tasks"], "provider progress")
    require((b"GLENDA:NGINX F9 " if sendfile else b"GLENDA:NGINX F12 ") not in b, "unexpected transfer path")
    require(not sendfile or retries, "no F12 backpressure")
    registrations = re.findall(rb"GLENDA:NGINX registered peer=\d tid=\d epoch=(\d+) serial=(\d+) target=(\d+)", b)
    require(len({x[:2] for x in registrations}) == len(registrations), "duplicate admission")
    queued = sorted(re.findall(rb'3#3: task #(\d+) added to thread pool "files"', a+b))
    callbacks = sorted(re.findall(rb"3#3: run completion handler for task #(\d+)\b", a+b))
    require(len(set(queued)) == len(queued) and queued == callbacks and len(queued) >= progress, "task accounting")
    return dict(trial=folder.name, arch=meta["arch"], qemu=meta["qemu"], method=int(method),
                profile=meta["boots"][-1]["1"]["profile"], volume=web["volume_sha256"],
                response_bytes=web["prefix"], progress=progress, tasks=len(queued), again=retries,
                submitted=ack["submitted"], tcp_short=short, tcp_bytes=dict(sent),
                client_ns=dict(concurrent=replies[0]-requests[1], original=replies[1]-requests[0],
                               supervisor=stamps[cut+1]-stamps[cut], keepalive=replies[2]-requests[2],
                               new_range=replies[3]-requests[3], **pause),
                wait_registrations=dict(Counter(int(x[2]) for x in registrations)),
                layout=verify_layout(a, b), execution=evidence, input_sha256={name: digest(v) for name, v in raw.items()})


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("trials", type=Path, nargs="+")
    cli.add_argument("--matrix", action="store_true", help="require each ISA, profile and transfer combination exactly once")
    cli.add_argument("--historical", action="store_true", help="also accept pre-barrier diagnostics")
    args = cli.parse_args()
    reports = [replay(p, not args.historical) for p in args.trials]
    if args.matrix:
        expected = {(arch, profile, method) for arch in ("aarch64", "loongarch64", "riscv64", "x86_64")
                    for profile in (0, 1) for method in (9, 12)}
        keys = {(r["arch"], r["profile"], r["method"]) for r in reports}
        require(keys == expected and len(reports) == len(expected), "incomplete or repeated trial matrix")
        require(len({r["execution"]["app"] for r in reports}) == len(reports),
                "repeated guest instance")
    print(json.dumps(reports, indent=2))
