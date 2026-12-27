#!/usr/bin/env python3
"""Explicit Native sender comparisons. One Go bench image and one clock policy per sweep."""
import argparse
import json
from pathlib import Path
import re
from statistics import median
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
import bench  # noqa: E402
from smp import (PLATFORMS, check, devices, firmware, firmware_paths, kernel_args,  # noqa: E402
                 qemu_command, sha)

MODES = ("gate", "ack-only", "checked")
COUNTS = (2, 4, 8)
RESUME = ("off", "local")
DECISIONS = ("resumed", "limit", "ready", "service", "due", "interrupted")
COST = ("entries", "wait", "hold", "max_wait", "max_hold")


def accounting(lines, n, mode, requests, tids, clock, resume=None):
    prefix = "GLENDA:NATIVE_"

    def lanes(tag, keys, extra=""):
        rows = {}
        pattern = prefix + tag + r" cpu=(\d+) " + extra + " ".join(k + r"=(\d+)" for k in keys)
        for s in lines:
            if s.startswith(prefix + tag):
                cpu, *values = bench.fields(s, pattern)
                check(cpu not in rows, "duplicate "+tag)
                rows[cpu] = dict(zip(keys, values))
        return rows

    online = set(range(n))
    queue = lanes("QUEUE", ("attempts", "local", "ticks", "errors", "accepted", "acks", "gate"),
                  f"mode={mode} ")
    ack = lanes("ACK", ("drained", "direct", "changed"))
    gates = lanes("GATE", COST + ("batches", "requests", "peak"))
    check(mode in MODES and n in COUNTS and queue.keys() == gates.keys() == online and
          ack.keys() == (set() if mode == "gate" else online), "wrong queue or ACK census")
    calls = lanes("CPU", ("calls", "timers", "idle", "ipi"))
    clocks = lanes("CLOCK", ("attempts", "local", "errors", "ticks", "gate", "wait", "hold"),
                   f"mode={clock} ")
    terminal = lanes("INFLIGHT", ("tid", "method", "published", "stale"))
    check(calls.keys() == clocks.keys() == online and (not terminal or terminal.keys() == online),
          "missing terminal or Invoke census")
    decisions = lanes("RESUME", DECISIONS)
    check(resume is None or resume in RESUME and terminal.keys() == online,
          "resume comparison requires terminal receipts")
    check(decisions.keys() == (online if resume == "local" else set()), "wrong resume census")
    stopped = set()
    methods = {cpu: {} for cpu in online}
    for s in lines:
        if s.startswith(prefix+"METHOD"):
            m = re.fullmatch(prefix+r"METHOD cpu=(\d+) kind=(submit|ack|other) (.*)", s)
            check(m, "malformed method receipt")
            cpu, kind = int(m[1]), m[2]
            check(cpu in methods and kind not in methods[cpu], "unexpected method receipt")
            values = bench.fields(m[3], " ".join(k+r"=(\d+)" for k in COST))
            row = methods[cpu][kind] = dict(zip(COST, values))
            check(row["max_wait"] <= row["wait"] and row["max_hold"] <= row["hold"] and
                  (row["entries"] or not (row["wait"] or row["hold"])), "invalid method cost")

    result = []
    for cpu in range(n):
        q, g, m = queue[cpu], gates[cpu], methods[cpu]
        check(len(m) == 3, "missing method")
        for key in COST:
            combine = max if key.startswith("max_") else sum
            check(g[key] == combine(x[key] for x in m.values()), "unbalanced method "+key)
        kicks, ack_gate = m["submit"]["entries"], m["ack"]["entries"]
        # Go has a single-record KICK and one outstanding loan per M.
        check(kicks == g["requests"] and g["peak"] == int(kicks > 0) and not g["batches"],
              "unexpected KICK size or lost service request")
        # A lane can lose SERVICE to the root reaper exactly once.
        # Legacy logs get no credit for a missing or inferred stop.
        t = terminal.get(cpu, dict(tid=0, method=0, published=0, stale=0))
        tid, op, published = t["tid"], t["method"], t["published"]
        check(not t["stale"] and published in (0, 1), "stale carrier or bad publication")
        if tid:
            check(tid in tids and tid not in stopped and op in (0x407, 0x510, 0x511),
                  "invalid terminal syscall")
            stopped.add(tid)
        else:
            check(not op and not published, "unowned terminal receipt")
        eligible = op == 0x511 and mode != "gate" or op == 0x510 and mode == "checked"
        check(not published or eligible, "ineligible terminal publication")
        lost_kick = int(op == 0x510)
        lost_ack = int(op == 0x511)
        lost_clock = int(op == 0x407)
        # Sender counters include already-published loans, even if the
        # operation never reached service. Exclude these from normal work.
        local_kick = q["accepted"]-lost_kick*published
        local_ack = q["acks"]-lost_ack*published
        check(min(local_kick, local_ack) >= 0, "missing terminal publication")
        direct = changed = ack_handover = kick_fallback = ack_fallback = 0
        if mode == "gate":
            check(not any(q.values()), "gate run used local queue")
        else:
            a = ack[cpu]
            direct, changed = a["direct"], a["changed"]
            check(not q["errors"] and q["local"] == local_kick+local_ack+published <= q["attempts"] and
                  (q["local"] or not q["ticks"]), "invalid local admissions")
            check(a["drained"] == q["acks"] and direct+changed <= q["acks"] and direct <= local_ack, "invalid ACK proof")
            ack_handover = local_ack-direct
            check(ack_gate >= ack_handover and q["gate"] == local_kick+ack_handover+published,
                  "invalid post-publication handover")
            ack_fallback = ack_gate-ack_handover
            if mode == "ack-only":
                check(not local_kick, "ack-only admitted a KICK")
            else:
                check(local_kick <= kicks, "extra local KICK")
                kick_fallback = kicks-local_kick
            check(q["attempts"] == local_kick+local_ack+kick_fallback+ack_fallback+int(eligible),
                  "unreconciled pre-admission fallback")
        check(calls[cpu]["calls"] == kicks+ack_gate+direct+clocks[cpu]["attempts"]+int(bool(tid))
              and m["other"]["entries"] >= clocks[cpu]["gate"]+int(bool(tid)),
              "unreconciled CPU syscall count")
        if decisions:
            r = decisions[cpu]
            # A terminal submission has no local return. A stopped ACK
            # that was already published still lacks a delivery proof.
            check(sum(r.values()) == clocks[cpu]["local"] + direct and r["limit"] <= r["resumed"],
                  "unreconciled resume decisions")
        result.append(dict(cpu=cpu, stopped_kick=lost_kick, stopped_ack=lost_ack,
                           stopped_clock=lost_clock, stopped_published=published, kick=kicks, local_kick=local_kick, kick_fallback=kick_fallback,
                           ack=ack_gate+direct, local_ack=local_ack, direct=direct, changed=changed,
                           ack_gate=ack_gate, ack_fallback=ack_fallback, ack_handover=ack_handover,
                           attempts=q["attempts"], ticks=q["ticks"], methods=m))

    totals = {key: sum(r[key] for r in result) for key in result[0] if key not in ("cpu", "methods")}
    gap = requests-totals["ack"]
    # The group exit has no returning ACK. Other Ms may still own a
    # blocked wait or a response in flight. No per-M exit census exists.
    # An interrupted ACK still has an earlier serviced KICK. A thread
    # stopped at ReadClock or before KICK dispatch cannot have one.
    check(totals["kick"] == requests and totals["ack"] > 0 and len(stopped) < n and
          1+totals["stopped_ack"] <= gap <= len(tids)-totals["stopped_kick"]-totals["stopped_clock"],
          "unexplained KICK/ACK gap at process exit")
    check((totals["local_kick"] > 0) == (mode == "checked") and
          (totals["direct"] > 0) == (mode != "gate"), "queue policy not exercised")
    sends = []
    senders = set()
    for line in lines:
        if line.startswith(prefix+"SEND"):
            a, ta, start, end, b, tb, left, right = bench.fields(
                line, prefix+r"SEND a=(\d+),(\d+),(\d+),(\d+) b=(\d+),(\d+),(\d+),(\d+)")
            check(mode == "checked" and a in online and b in online and a != b and a not in senders
                  and ta in tids and tb in tids and ta != tb and min(end, right) > max(start, left)
                  and queue[a]["accepted"] and queue[b]["accepted"], "invalid local submit witness")
            senders.add(a)
            sends.append(dict(cpus=[a, b], tids=[ta, tb], overlap_ticks=min(end, right)-max(start, left)))
    report = dict(totals=totals, exit_gap=gap, lanes=result, senders=sends,
                  inflight=[dict(cpu=i, **terminal[i]) for i in sorted(terminal)])
    if decisions:
        check(any(r["resumed"] for r in decisions.values()), "no actual local continuation")
        report["decisions"] = [dict(cpu=i, **decisions[i]) for i in sorted(decisions)]
    return report


def inspect(text, arch, n, clock, queue, resume=None):
    trace = bench.inspect(text, arch, n, clock)
    lines = text.splitlines()
    stop = lines.index("GLENDA:PROCESS exit pid=1 status=0 wait=0")
    done = lines.index(f"GLENDA:NATIVE EXIT status=0 requests={trace['requests']}")
    markers = tuple("GLENDA:NATIVE_"+t for t in ("QUEUE", "GATE", "METHOD", "ACK", "SEND", "INFLIGHT", "RESUME"))
    check(all(stop < i < done for i, s in enumerate(lines) if s.startswith(markers)),
          "queue receipt outside shutdown")
    tids = {1, *map(int, re.findall(r"^GLENDA:THREAD started tid=(\d+)$", text, re.M))}
    check(len(tids) == trace["carriers"], "carrier mismatch")
    trace["queue"] = queue
    if resume is not None:
        trace["resume"] = resume
    trace["sender"] = accounting(lines, n, queue, trace["requests"], tids, clock, resume)
    return trace


def filename(name):
    m = re.fullmatch(r"([a-z0-9_]+)-([248])-(gate|ack-only|checked)(?:-(off|local))?(?:-\d+)?\.log", name)
    check(m, "expected ARCH-N-QUEUE[-RESUME][-ROUND].log")
    return m


def read(path, clock):
    m = filename(path.name)
    result = inspect(path.read_text(errors="replace"), m[1], int(m[2]), clock, m[3], m[4])
    return dict(name=path.name, sha256=sha(path), **result)


def schedule(meta):
    for key, allowed in (("arches", PLATFORMS), ("cpus", COUNTS), ("queue", MODES)):
        values = meta[key]
        check(type(values) is list and values and len(values) == len(set(values)) and
              all(x in allowed for x in values), "duplicate or invalid "+key)
    policies = meta["queue"]
    check(all(type(n) is int for n in meta["cpus"]) and meta["clock"] in ("gate", "local")
          and type(meta["rounds"]) is int and 1 <= meta["rounds"] <= 20, "invalid run schedule")
    variants = [None]
    if "resume" in meta:
        variants = meta["resume"]
        check(variants in (list(RESUME), list(reversed(RESUME))), "select both resume variants")
        check(meta["clock"] == "local" or "gate" not in policies, "no local return to resume")
    else:
        check("gate" in policies and len(policies) >= 2, "select gate and at least one candidate explicitly")
    for r in range(meta["rounds"]):
        for arch in meta["arches"]:
            for i, n in enumerate(meta["cpus"]):
                offset = (r+i) % len(policies)
                for policy in policies[offset:]+policies[:offset]:
                    for resume in (variants if (r+i) % 2 == 0 else variants[::-1]):
                        suffix = f"-{resume}" if resume else ""
                        yield arch, n, policy, f"{arch}-{n}-{policy}{suffix}-{r}.log"


def analyze(runs):
    check(runs and len({r["sha256"] for r in runs}) == len(runs), "empty or repeated measurement")
    groups = {}
    for row in runs:
        groups.setdefault((row["arch"], row["cpus"], row["clock"], row["queue"], row.get("resume", "")), []).append(row)
    comparisons = []
    for (arch, n, clock, mode, resume), group in sorted(groups.items()):
        baseline = groups.get((arch, n, clock, "gate", resume), [])
        off = groups.get((arch, n, clock, mode, "off"), [])
        totals = {key: sum(r["sender"]["totals"][key] for r in group)
                  for key in group[0]["sender"]["totals"]}
        phases = {}
        for phase in bench.PHASES:
            values = [r["phases"][phase]["elapsed_ns"] for r in group]
            mid = median(values)
            base = [r["phases"][phase]["elapsed_ns"] for r in baseline]
            phases[phase] = dict(median_ns=mid, minimum_ns=min(values), maximum_ns=max(values),
                                 vs_gate=round(median(base)/mid, 5) if base else None)
            if resume:
                paired = [r["phases"][phase]["elapsed_ns"] for r in off]
                phases[phase]["vs_off"] = round(median(paired)/mid, 5) if paired else None
        comparisons.append(dict(arch=arch, cpus=n, clock=clock, queue=mode, samples=len(group),
                                totals=totals, direct_fraction=round(totals["direct"]/totals["ack"], 6),
                                exit_gap=sum(r["sender"]["exit_gap"] for r in group), phases=phases))
        if resume:
            comparisons[-1]["resume"] = resume
        if resume == "local":
            comparisons[-1]["decisions"] = {
                key: sum(lane[key] for r in group for lane in r["sender"]["decisions"])
                for key in DECISIONS}
    return comparisons


def replay(out):
    meta = json.loads((out/"inputs.json").read_text())
    check(meta["source"] == sha(bench.SOURCE) and re.fullmatch(r"[0-9a-f]{64}", meta["image"]),
          "source or image identity")
    runs = [read(out/name, meta["clock"]) for _, _, _, name in schedule(meta)]
    check(len(runs) == len(list(out.glob("*.log"))), "extra boot logs")
    return json.dumps(dict(inputs=meta, comparisons=analyze(runs), runs=runs), indent=2)+"\n"


def capture(args):
    out, image = args.report, args.image.resolve()
    meta = dict(arches=args.arch, cpus=args.cpus, clock=args.clock, queue=args.queue, rounds=args.rounds)
    if args.resume:
        meta["resume"] = args.resume
    jobs = list(schedule(meta))
    meta.update(image=sha(image), source=sha(bench.SOURCE),
                firmware={a: [sha(p) for p in firmware_paths(a)] for a in args.arch},
                qemu={a: sp.check_output(qemu_command(a)+["--version"], text=True).splitlines()[0]
                      for a in args.arch})
    out.mkdir(parents=True)
    (out/"inputs.json").write_text(json.dumps(meta, indent=2)+"\n")
    with tempfile.TemporaryDirectory() as tmp:
        for arch, n, mode, name in jobs:
            while int(re.search(r"MemAvailable:\s+(\d+)", Path("/proc/meminfo").read_text())[1]) <= (
                    args.min_memory_gib << 20):
                time.sleep(5)
            cmd = firmware(arch, image, Path(tmp), n)+devices(arch, None)
            line = f"glenda.native.overlap=on glenda.native.clock={args.clock} glenda.native.queue={mode}"
            resume = filename(name)[4]
            if resume:
                line += f" glenda.native.resume={resume}"
            cmd += kernel_args(line)
            with (out/name).open("xb") as log:
                sp.run(cmd, stdin=sp.DEVNULL, stdout=log, stderr=sp.STDOUT, timeout=120, check=True)
            result = read(out/name, args.clock)
            s = result["sender"]
            print(name, s["totals"], "exit_gap", s["exit_gap"], flush=True)
    check(sha(image) == meta["image"], "changed image")
    (out/"summary.json").write_text(replay(out))


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--image", type=Path)
    p.add_argument("--arch", nargs="+", choices=PLATFORMS, default=list(PLATFORMS))
    p.add_argument("--cpus", nargs="+", type=int, choices=COUNTS, default=list(COUNTS))
    p.add_argument("--rounds", type=int, choices=range(1, 21), default=1)
    p.add_argument("--min-memory-gib", type=int, default=6)
    p.add_argument("--clock", choices=("gate", "local"))
    p.add_argument("--queue", nargs="+", choices=MODES)
    p.add_argument("--resume", nargs="+", choices=RESUME, help="paired off local with the same queue policy")
    g = p.add_mutually_exclusive_group(required=True)
    g.add_argument("--report", type=Path)
    g.add_argument("--replay", type=Path)
    g.add_argument("--inspect", nargs="+", type=Path)
    args = p.parse_args()
    if args.report:
        if not args.image or not args.clock or not args.queue:
            p.error("--report requires --image, --clock and --queue")
        capture(args)
    elif args.queue or args.image or args.resume:
        p.error("--queue, --image and --resume are capture options")
    elif args.inspect:
        if not args.clock:
            p.error("--inspect requires an explicit --clock")
        runs = [read(f, args.clock) for f in args.inspect]
        print(json.dumps(dict(comparisons=analyze(runs), runs=runs), indent=2))
    else:
        if args.clock:
            p.error("--replay uses the recorded clock")
        summary = replay(args.replay)
        check(summary == (args.replay/"summary.json").read_text(), "changed queue evidence")
        print(summary, end="")
