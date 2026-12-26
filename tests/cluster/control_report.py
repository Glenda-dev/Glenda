#!/usr/bin/env python3
"""Revalidate three-node shutdown, interruption and partition trials offline."""

import argparse
from itertools import product
import json
from pathlib import Path
import re

import cuts
import evidence
from evidence import require
import handles
import pairs

WORKLOADS = ("handles", "review", "cuts", "partition", "pairs")


def once(raw, item):
    require(raw.count(item.encode()) == 1, f"missing or duplicate {item}")


def storage_cost(raw, node):
    lines = re.findall(rb"GLENDA:COST node=" + str(node).encode() + rb" [^\r\n]*", raw)
    require(lines, f"missing cost samples on {node}")
    fields = re.findall(rb"(\w+)=(\d+)\b", lines[-1])
    counters = {k.decode(): int(v) for k, v in fields}
    require(len(fields) == len(counters), "ambiguous cost labels")
    for name in ("control", "block", "p50_ns", "block_p50_ns", "elapsed_ns", "peak"):
        require(counters[name] > 0, f"missing {name} on {node}")
    require(counters["p99_ns"] >= counters["p50_ns"] and counters["block_p99_ns"] >= counters["block_p50_ns"]
            and counters["staged"] >= counters["useful"] > 0 and counters["dropped"] == 0, "incomplete cost samples")
    if node == 1:
        require(counters["pause_ns"] > 0 and counters["review_ns"] > 0 and counters["services"] == 1
                and counters["saves"] > 0 and counters["syncs"] == 3 * counters["saves"], "missing review costs")
    return counters


def files(meta, logs, read):
    state = handles.verify(logs, meta["workload"])
    require(meta["handoff"] == dict(state, offsets=[8, 16], source_stopped=True,
            file_sha256=evidence.digest(read("renamed.bin"))), "file handoff report differs from the guest")
    require(read("renamed.bin") == b"Glenda-AGlenda-B" + b"a" * 4080 and read("replacement.bin") == b"Glenda-new",
            "wrong old or replacement contents")
    disk = read("handles.debugfs")
    require([int(n) for n in re.findall(rb"^Inode: (\d+)\s+Type: regular", disk, re.M)] ==
            [state["inode"], state["replacement"]] and
            f"Inode {state['orphan']} is not in use".encode() in disk, "wrong inode identities on disk")
    check = read("e2fsck.log")
    require(b"Pass 5: Checking group summary information" in check and b"/57344 blocks" in check
            and b"WARNING" not in check and b"errors" not in check, "missing postflight filesystem check")
    return dict(**state, cost={i: storage_cost(logs[i], i) for i in (1, 2)})


def restart(meta, phases, logs):
    require(meta["cuts"] == {"fresh": "paused", "recovered": "complete"} and
            meta["held_operations"] == {"fresh": 16, "recovered": 16}, "missing boot interruptions")
    source = phases["fresh"]["boots"][0]
    profile = phases["fresh"]["profile"]
    for phase, report in phases.items():
        recovered = phase == "recovered"
        cuts.verify(logs[phase], source, recovered)
        for node, boot in enumerate(report["boots"], 1):
            raw = logs[phase][node]
            end = "complete" if recovered else "paused"
            once(raw, f"GLENDA:CUTS {end} id={node} boot={boot}")
            if recovered:
                before = phases["fresh"]["boots"][node - 1]
                once(raw, f"GLENDA:CUTS recovered id={node} old={before} boot={boot} old_authority=denied cases=16")
    a = logs["fresh"][1]
    once(a, "GLENDA:CUTS quota id=1 source=24 duplicate=stable changed=denied last=1 permit=withheld release=once")
    once(a, f"GLENDA:CUTS revoke id=1 paths=4 partial=blocked late=denied independent=active mode={1+profile}")
    once(a, f"GLENDA:CUTS window id=1 mode={1+profile} stage=sealed bytes=4096")
    if profile:
        once(a, "GLENDA:CUTS window id=1 mode=2 stage=writable branch=draining missing=2")
    result = dict(source=source, held=16, recovered=48, serving=False,
                  first_op=[source, (0x56 << 56) + 100], last_op=[source, (0x56 << 56) + 115])
    if "budget" in meta or any(b"GLENDA:BUDGET " in raw for phase in logs.values() for raw in phase.values()):
        budget = cuts.verify_budget(logs["fresh"], source)
        require(cuts.verify_budget(logs["recovered"], source, budget) == budget, "changed budget")
        require(meta.get("budget", budget) == budget, "wrong budget summary")
        result["budget"] = budget
    if "flow" in meta or any(b"GLENDA:FLOW " in raw for phase in logs.values() for raw in phase.values()):
        flow = cuts.verify_flow(logs["fresh"], source, phases["fresh"]["boots"][2], meta["boots"][0]["1"]["version"])
        require(meta.get("flow") == flow, "wrong pressure summary")
        require(not any(b"GLENDA:FLOW " in raw for raw in logs["recovered"].values()), "pressure work replayed")
        result["flow"] = flow
    return result


def partition(meta, report, logs):
    profile = report["profile"]
    for node, boot in enumerate(report["boots"], 1):
        raw = logs[node]
        once(raw, f"GLENDA:PARTITION saturated id={node} depth=16 member=1 revoke=1 cancel=1 complete=1 query=1")
        once(raw, f"GLENDA:PARTITION armed id={node} profile={profile} boot={boot}")
        if profile:
            once(raw, f"GLENDA:PARTITION rc-lost id={node} profile=1 boot={boot} tls=2")
        else:
            once(raw, f"GLENDA:PARTITION expired id={node} profile=0 boot={boot} eligible=0")
        for stage in ([1, 3] if profile else [1, 2, 3]):
            allow = "false" if stage == 2 else "true"
            once(raw, f"GLENDA:PARTITION admission id={node} stage={stage} eligible={allow} grant={allow} transfer={allow}")
        once(raw, f"GLENDA:PARTITION recovered id={node} profile={profile} boot={boot} old_sid=denied")
    p = meta["partition"]
    require(p["nodes"] == 3 and p["seconds"] > 0 and p["transport"] == ("RXE" if profile else "tap")
            and p["old_sid"] == "denied", "bad link intervention")
    return p


def verify(folder):
    meta = json.loads((folder / "membership.json").read_bytes())
    workload = meta["workload"]
    require(workload in WORKLOADS, "unsupported trial")
    require(len(meta["boots"]) in (1, 2), "unexpected number of boots")
    attempts = {}
    logs = {}
    inputs = {}

    def read(name):
        data = (folder / name).read_bytes()
        stamp = evidence.digest(data)
        require(inputs.setdefault(name, stamp) == stamp, "log changed during replay")
        return data

    last = "recovered" if len(meta["boots"]) == 2 else "fresh"
    for phase in ("fresh", "recovered")[:len(meta["boots"])]:
        current = evidence.replay(folder, phase, evacuated=phase == last and workload in ("handles", "review"))
        attempts[phase] = current
        inputs.update(current["receipts"])
        logs[phase] = {n: read(f"{phase}-{n}.log") for n in (1, 2, 3)}
        for n, raw in logs[phase].items():
            profile = current["profile"]
            once(raw, f"GLENDA:VECTORS verified node={n} profile={profile} count={12 if profile else 4}")
        for key in ("kernel", "arch", "profile", "qemu"):
            require(current[key] == attempts["fresh"][key], f"changed {key} between boots")
    require(meta == json.loads(read("membership.json")), "changed membership")
    if workload == "cuts":
        require(last == "recovered", "restart evidence required")
        outcome = restart(meta, attempts, logs)
    elif workload in ("handles", "review"):
        outcome = files(meta, logs[last], read)
    elif workload == "pairs":
        online = {n: {"boot": boot} for n, boot in enumerate(attempts[last]["boots"], 1)}
        outcome = pairs.verify(logs[last], online, attempts[last]["profile"])
        require(meta["pairs"] == outcome, "changed Word outcome")
        if attempts[last]["profile"]:
            pairs.check_direct(meta["rxe"][last]["phases"]["final"])
    else:
        outcome = partition(meta, attempts[last], logs[last])
    result = {k: attempts["fresh"][k] for k in ("arch", "profile", "kernel", "qemu")}
    if "build" in meta:
        build = meta["build"]
        require(set(build) == {"revision", "launcher", "init"}
                and (build["revision"] is None or evidence.valid_id(build["revision"], 40))
                and evidence.valid_id(build["launcher"]) and set(build["init"]) == set(evidence.ISAS)
                and all(evidence.valid_id(v) for v in build["init"].values())
                and len(set(build["init"].values())) == 4, "invalid build identities")
        result["build"] = build
    result.update(workload=workload, outcome=outcome, inputs=evidence.digest(json.dumps(inputs, sort_keys=True).encode()))
    result["boots"] = {p: a["boots"] for p, a in attempts.items()}
    result["fabric"] = {p: a["fabric"] for p, a in attempts.items() if "fabric" in a}
    return result


def combine(trials, work):
    require(trials and all(t["workload"] == work for t in trials), "wrong workload")
    keys = {(t["arch"], t["profile"]) for t in trials}
    require(keys == set(product(evidence.ISAS, (0, 1))) and len(keys) == len(trials), "incomplete matrix")
    for field in ("qemu", "kernel"):
        require(len({t[field] for t in trials}) == 1, f"mixed {field}")
    require(all(t.get("build") == trials[0].get("build") for t in trials), "mixed service builds")
    require(len({t["inputs"] for t in trials}) == len(trials), "repeated input")
    fabrics = [f for t in trials for f in t["fabric"].values()]
    require(len({(f["linux"], f["initrd"]) for f in fabrics}) == 1, "mixed RXE images")
    return dict(workload=work, status="simulation_pass", cases=len(trials), trials=trials)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folders", type=Path, nargs="+")
    parser.add_argument("--matrix", choices=WORKLOADS)
    parser.add_argument("--flow", action="store_true", help="require saturated receives and recycled slot checks")
    parser.add_argument("--budget", action="store_true", help="require the five additional quota and reservation cuts")
    args = parser.parse_args()
    trials = [verify(p) for p in sorted(args.folders)]
    if args.flow:
        require(all(t["workload"] == "cuts" and "flow" in t["outcome"] for t in trials), "missing flow controls")
    if args.budget:
        require(all(t["workload"] == "cuts" and "budget" in t["outcome"] for t in trials),
                "no per-operation quota replay in this run")
    print(json.dumps(combine(trials, args.matrix) if args.matrix else trials, indent=2))


if __name__ == "__main__":
    main()
