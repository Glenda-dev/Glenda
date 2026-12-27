#!/usr/bin/env python3
"""Rotate Native service admission policies while keeping the Go workload fixed."""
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
import bench
import bench_queue as queue
from smp import PLATFORMS, check, devices, firmware, firmware_paths, kernel_args, qemu_command, sha

POLICIES = ("spin", "fifo", "park")
COUNTERS = ("entries", "contended", "parked", "waits")
SUMS = COUNTERS + ("wait_ns", "hold_ns", "idle_ipi", "user_ipi", "timers")
TAILS = ("max_wait_ns", "max_hold_ns")


def schedule(meta):
    for key, valid in (("arches", PLATFORMS), ("cpus", queue.COUNTS), ("service", POLICIES)):
        values = meta[key]
        check(type(values) is list and values and all(v in valid for v in values) and
              len(set(values)) == len(values), "invalid or duplicate "+key)
    policies = meta["service"]
    check("spin" in policies and len(policies) >= 2, "select spin and at least one candidate")
    check(all(type(n) is int for n in meta["cpus"]) and meta["queue"] in queue.MODES and
          meta["clock"] in ("local", "gate") and type(meta["rounds"]) is int and
          1 <= meta["rounds"] <= 20, "invalid workload schedule")
    for r in range(meta["rounds"]):
        for i, arch in enumerate(meta["arches"]):
            for j, n in enumerate(meta["cpus"]):
                offset = (r+i+j) % len(policies)
                for mode in policies[offset:]+policies[:offset]:
                    yield arch, n, mode, f"{arch}-{n}-{mode}-{r}.log"


def inspect(text, arch, n, clock, sender, policy):
    check(policy in POLICIES, "invalid service policy")
    # Explicit off requires complete INFLIGHT evidence and no local resume.
    trace = queue.inspect(text, arch, n, clock, sender, "off")
    lines = text.splitlines()
    stop = lines.index("GLENDA:PROCESS exit pid=1 status=0 wait=0")
    done = lines.index(f"GLENDA:NATIVE EXIT status=0 requests={trace['requests']}")

    def census(tag, keys, extra=""):
        prefix = "GLENDA:NATIVE_"+tag
        pattern = prefix+r" cpu=(\d+) "+extra+" ".join(k+r"=(\d+)" for k in keys)
        rows = {}
        for i, line in enumerate(lines):
            if line.startswith(prefix):
                cpu, *values = bench.fields(line, pattern)
                check(stop < i < done and cpu not in rows, "misplaced or duplicate "+tag)
                rows[cpu] = dict(zip(keys, values))
        check(set(rows) == set(range(n)), "incomplete "+tag)
        return rows

    service = census("SERVICE", COUNTERS, f"policy={policy} ")
    cpu = census("CPU", ("calls", "timers", "idle", "ipi"))
    hz = trace["evidence"]["hz"]
    lanes = []
    for row in trace["sender"]["lanes"]:
        i = row["cpu"]
        methods = row["methods"].values()
        stats = service[i]
        # The queue verifier reconciles these methods with NATIVE_GATE.
        check(stats["entries"] == sum(m["entries"] for m in methods), "service entry mismatch")
        check(stats["parked"] <= stats["contended"] <= stats["entries"] and
              stats["parked"] <= stats["waits"] and bool(stats["waits"]) == bool(stats["parked"]) and
              (policy == "park" or not stats["waits"]), "invalid service park accounting")
        costs = {}
        for key in ("wait", "hold", "max_wait", "max_hold"):
            combine = max if key.startswith("max_") else sum
            costs[key+"_ns"] = combine(m[key] for m in methods)*10**9//hz
        lanes.append(dict(cpu=i, **stats, **costs, idle_ipi=cpu[i]["idle"],
                          user_ipi=cpu[i]["ipi"], timers=cpu[i]["timers"]))
    trace.update(service=policy, lanes=lanes)
    return trace


def read(out, meta, job):
    arch, n, policy, name = job
    path = out/name
    trace = inspect(path.read_text(errors="replace"), arch, n, meta["clock"], meta["queue"], policy)
    return dict(name=name, sha256=sha(path), **trace)


def totals(lanes):
    result = {k: sum(lane[k] for lane in lanes) for k in SUMS}
    result.update({k: max(lane[k] for lane in lanes) for k in TAILS})
    return result


def analyze(runs):
    check(runs and len({r["sha256"] for r in runs}) == len(runs), "duplicate or missing run")
    groups = {}
    for row in runs:
        key = row["arch"], row["cpus"], row["clock"], row["queue"], row["service"]
        groups.setdefault(key, []).append(row)
    comparisons = []
    for (arch, n, clock, sender, policy), group in sorted(groups.items()):
        baseline = groups.get((arch, n, clock, sender, "spin"), [])
        check(len(group) == len(baseline), "incomplete spin comparison")
        phases = {}
        for phase in bench.PHASES:
            samples = [r["phases"][phase] for r in group]
            times = [s["elapsed_ns"] for s in samples]
            mid = median(times)
            base = median(r["phases"][phase]["elapsed_ns"] for r in baseline)
            phases[phase] = dict(median_ns=mid, min_ns=min(times), max_ns=max(times),
                                 items_per_sec=int(samples[0]["items"]*10**9/mid),
                                 vs_spin=round(base/mid, 6),
                                 overlap_runs=sum(bool(s["worker_pairs"]) for s in samples))
        by_cpu = [dict(cpu=i, **totals([r["lanes"][i] for r in group])) for i in range(n)]
        comparisons.append(dict(arch=arch, cpus=n, clock=clock, queue=sender, service=policy,
                                samples=len(group), phases=phases, totals=totals(by_cpu), by_cpu=by_cpu))
    return comparisons


def platforms(arches):
    return {a: [sha(p) for p in firmware_paths(a)] for a in arches}


def replay(out):
    meta = json.loads((out/"inputs.json").read_text())
    jobs = list(schedule(meta))
    check(meta["source"] == sha(bench.SOURCE) and re.fullmatch("[0-9a-f]{64}", meta["image"]),
          "changed workload or invalid image digest")
    check(set(meta["firmware"]) == set(meta["qemu"]) == set(meta["arches"]) and
          all(meta["qemu"][a] and len(meta["firmware"][a]) == 2 and
              all(re.fullmatch("[0-9a-f]{64}", v) for v in meta["firmware"][a]) for a in meta["arches"]),
          "invalid platform identity")
    check({p.name for p in out.glob("*.log")} == {j[3] for j in jobs}, "missing or extra log")
    runs = [read(out, meta, job) for job in jobs]
    return json.dumps(dict(inputs=meta, comparisons=analyze(runs), runs=runs), indent=2)+"\n"


def capture(args):
    out = args.report
    image = args.image.resolve()
    meta = dict(arches=args.arch, cpus=args.cpus, clock=args.clock, queue=args.queue,
                service=args.service, rounds=args.rounds)
    jobs = list(schedule(meta))
    meta.update(image=sha(image), source=sha(bench.SOURCE), firmware=platforms(args.arch),
                qemu={a: sp.check_output(qemu_command(a)+["--version"], text=True).splitlines()[0]
                      for a in args.arch})
    out.mkdir(parents=True)
    (out/"inputs.json").write_text(json.dumps(meta, indent=2)+"\n")
    for job in jobs:
        arch, n, policy, name = job
        while int(re.search(r"MemAvailable:\s+(\d+)", Path("/proc/meminfo").read_text())[1]) <= (
                args.min_memory_gib << 20):
            time.sleep(5)
        with tempfile.TemporaryDirectory() as tmp:
            cmd = firmware(arch, image, Path(tmp), n)+devices(arch, None)
            cmd += kernel_args(f"glenda.native.overlap=on glenda.native.clock={args.clock} "
                               f"glenda.native.queue={args.queue} glenda.native.resume=off "
                               f"glenda.native.service={policy}")
            with (out/name).open("xb") as log:
                sp.run(cmd, stdin=sp.DEVNULL, stdout=log, stderr=sp.STDOUT, timeout=120, check=True)
        row = read(out, meta, job)
        print(name, row["phases"]["json"]["items_per_sec"], totals(row["lanes"]), flush=True)
    check(sha(image) == meta["image"] and platforms(args.arch) == meta["firmware"], "changed boot media")
    (out/"summary.json").write_text(replay(out))


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--image", type=Path)
    p.add_argument("--arch", nargs="+", choices=PLATFORMS, default=list(PLATFORMS))
    p.add_argument("--cpus", nargs="+", type=int, choices=queue.COUNTS, default=[4, 8])
    p.add_argument("--clock", choices=("local", "gate"), default="local")
    p.add_argument("--queue", choices=queue.MODES, default="checked")
    p.add_argument("--service", nargs="+", choices=POLICIES, default=list(POLICIES))
    p.add_argument("--rounds", type=int, choices=range(1, 21), default=1)
    p.add_argument("--min-memory-gib", type=int, default=6)
    group = p.add_mutually_exclusive_group(required=True)
    group.add_argument("--report", type=Path)
    group.add_argument("--replay", type=Path)
    args = p.parse_args()
    if args.report:
        if not args.image or args.min_memory_gib < 0:
            p.error("--report requires --image and a nonnegative memory floor")
        capture(args)
    else:
        if any(v.startswith("--") and v.split("=")[0] != "--replay" for v in sys.argv[1:]):
            p.error("--replay uses the recorded configuration")
        data = replay(args.replay)
        check(data == (args.replay/"summary.json").read_text(), "changed service evidence")
        print(data, end="")
