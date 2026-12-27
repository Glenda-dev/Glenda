#!/usr/bin/env python3
"""Fixed-work Linux futex relay. Both directions must actually sleep."""
import argparse
from collections import defaultdict
import json
from math import gcd
import os
from pathlib import Path
import re
from statistics import median
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from run import (BASE, COUNTS, MACHINES, build, check, check_amd64_aps, check_loongarch_aps,  # noqa: E402
                 check_remote_calls, digest, launch, qemu_command)
from qemu_platform import firmware_paths  # noqa: E402
from bench_report import counters, intervals, tails  # noqa: E402
from wide import extract  # noqa: E402
from words import compiler_runtime  # noqa: E402
from receipts import drain, records, refill  # noqa: E402

SOURCE = Path(__file__).with_suffix(".c")
WORKERS, WARM, N = 8, 16, 128
LIMITS = (1, 2, 4, 8)


def jobs(config):
    counts, limits, rounds = (config[key] for key in ("cpus", "refill", "rounds"))
    check(config["arch"] in MACHINES and type(rounds) is int and 1 <= rounds <= 20, "invalid sweep")
    for seq, allowed in ((counts, COUNTS), (limits, LIMITS)):
        check(seq and all(type(v) is int and v in allowed for v in seq)
              and len(seq) == len(set(seq)), "bad CPU or refill set")
    for r in range(rounds):
        for i in range(len(counts)):
            j = (i + r) % len(counts)
            for limit in (limits if (j + r) % 2 == 0 else limits[::-1]):
                yield f"relay-{r}-{counts[j]}-{limit}.log", counts[j], limit


def capture(args):
    arch, out = args.arch, args.report
    root = args.root / arch
    base, image = root / "base.ext4", args.image
    firmware = firmware_paths(arch)
    app = out / "relay"
    out.mkdir(parents=True)
    with tempfile.TemporaryDirectory() as td:
        runtime = [] if arch == "x86_64" else compiler_runtime(args.mirror, args.root, arch, Path(td))
        build(root / "probe-sysroot", app, arch, SOURCE, runtime=runtime)
        libs = [digest(lib) for lib in runtime]
    compiler = "gcc" if arch == "x86_64" else "clang"
    config = dict(arch=arch, cpus=args.cpus, refill=args.refill, rounds=args.rounds,
                  compiler_runtime=libs, source=digest(SOURCE), app=digest(app),
                  image=digest(image), root=digest(base),
                  firmware=[digest(path) for path in firmware], launcher=digest(SOURCE.with_name("run.py")),
                  compiler=sp.check_output([compiler, "--version"], text=True).splitlines()[0],
                  qemu=sp.check_output([*qemu_command(arch), "--version"], text=True).splitlines()[0],
                  host_cpus=sorted(os.sched_getaffinity(0)), machine=MACHINES[arch],
                  accelerator="tcg", memory_mib=2048)
    (out / "inputs.json").write_text(json.dumps(config, indent=2) + "\n")
    with (out / "events.jsonl").open("x") as events:
        for name, cpus, limit in jobs(config):
            deadline = time.monotonic() + 300
            while True:
                mem = Path("/proc/meminfo").read_text()
                if all(int(re.search(key + r":\s+(\d+)", mem)[1]) > (threshold << 20)
                       for key, threshold in (("MemAvailable", args.min_memory_gib),
                                              ("SwapFree", args.min_swap_gib)) if threshold):
                    break
                check(time.monotonic() < deadline, "host memory threshold still unmet after 300s")
                time.sleep(5)
            check(sorted(os.sched_getaffinity(0)) == config["host_cpus"], "affinity changed")
            begin = time.monotonic_ns()
            launch(image, base, app, cpus, out / name, arch,
                   extra=(f"glenda.smp.refill={limit}",), init="/relay")
            event = dict(name=name, start_ns=begin, stop_ns=time.monotonic_ns(), sha256=digest(out / name))
            print(json.dumps(event), file=events, flush=True)
            inspect((out / name).read_text(errors="replace").splitlines(), arch, cpus, limit)
            print(name, flush=True)
    check(config["image"] == digest(image) and config["root"] == digest(base)
          and config["firmware"] == [digest(path) for path in firmware], "media changed")


def fields(line, marker, size):
    words = line.split()
    check(len(words) == size + 1 and words[0] == marker and
          all(re.fullmatch(r"0|[1-9][0-9]{0,19}", w) for w in words[1:]),
          f"bad {marker} record")
    values = list(map(int, words[1:]))
    check(max(values) < 1 << 64, f"overflow in {marker}")
    return values


def workload(lines, cpus):
    rows = [s for s in lines if s.startswith("RELAY_")]
    check(len(rows) == 2 + 3 * WORKERS and rows[-1] == "RELAY_DONE", "incomplete relay")
    probe = fields(rows[0], "RELAY_CLOCK", N)
    check(max(probe), "no clock progress")
    result = dict(clock=dict(ns=tails(probe), zeros=probe.count(0), observed_gcd_ns=gcd(*probe)))
    previous = 0
    base = None
    for phase, name in enumerate(("warm", "throughput", "latency")):
        count = WARM if phase == 0 else N
        samples, group = [], []
        for i in range(WORKERS):
            row = fields(rows[1 + phase * WORKERS + i], "RELAY_THREAD", 15 + N * (phase == 2))
            p, slot, peer, tid, addr, other, src, dst, gate, first, last, waits, wakes, tries, yields = row[:15]
            if base is None:
                base = addr
            check((p, slot, peer) == (phase, i, i ^ 1) and 1 < tid < 1 << 31 and
                  max(src, dst) < cpus, "bad worker, partner or CPU")
            check(base > 0 and base % 64 == 0 and addr == base + 64 * i and
                  other == base + 64 * peer, "invalid futex pair")
            check(previous <= gate <= first < last < gate + 20_000_000_000 and
                  all(row[15:]) and sum(row[15:]) <= last - first, "bad worker clock")
            check(waits == wakes == count and tries == wakes + yields and yields <= 65536,
                  "unmatched handoff or retry")
            group.append(row[:15])
            samples.extend(row[15:])
        check(len({r[3] for r in group}) == WORKERS and len({r[8] for r in group}) == 1,
              "duplicate thread or inconsistent gate")
        for a, b in zip(group[::2], group[1::2]):
            check(max(a[9], b[9]) < min(a[10], b[10]), "pair never overlapped")
        previous = max(r[10] for r in group)
        elapsed = previous - gate
        attempts = sum(r[13] for r in group)
        result[name] = dict(elapsed_ns=elapsed, tids=[r[3] for r in group],
                            waits=count * WORKERS, wakes=count * WORKERS,
                            attempts=attempts, empty_wakes=attempts - count * WORKERS,
                            yields=sum(r[14] for r in group),
                            endpoint_changes=sum(r[6] != r[7] for r in group))
        if samples:
            result[name]["iteration_ns"] = tails(samples)
        elif phase == 1:
            result[name]["handoffs_per_s"] = count * WORKERS * 1e9 / elapsed
    return result


def overlap(lines, cpus, data):
    spans = extract(lines, "GLENDA:CPU_SPAN ",
                    r"cpu=(\d+) slot=(\d+) tid=(\d+) decision=(\d+) root=(0x[0-9a-f]+) start=(\d+) end=(\d+)")
    width = len(spans)
    check(1 <= width <= cpus and extract(lines, "GLENDA:CPU_OVERLAP ", r"width=(\d+)") == [[width]],
          "wrong overlap width")
    for col in range(4):
        check(len({r[col] for r in spans}) == width, "duplicate overlap witness")
    tids = {1}
    for name in ("warm", "throughput", "latency"):
        tids.update(data[name]["tids"])
    for cpu, slot, tid, decision, root, start, end in spans:
        check(cpu < cpus and 1 <= slot <= 64 and tid in tids and decision and
              root and root % 4096 == 0 and start < end, "invalid user interval")
    ticks = min(s[6] for s in spans) - max(s[5] for s in spans)
    check(ticks > 0, "disjoint user intervals")
    return dict(width=width, common_ticks=ticks, witnesses=spans)


def inspect(lines, arch, cpus, limit):
    check(not any(re.search(r"panic|GLENDA:(FAIL|FATAL|FAULT|EXCEPTION|STOP_FAILED|BLOCK_ERROR)",
                            s, re.I) for s in lines), "guest failure")
    if arch == "x86_64":
        check_amd64_aps(lines, cpus, "relay")
    elif arch == "loongarch64":
        check_loongarch_aps(lines, cpus)
    check_remote_calls(lines, cpus, "relay")
    check([s.endswith(f" cpus={cpus}") for s in lines if s.startswith("root=")] == [True],
          "wrong boot topology")
    boot = extract(lines, "online=", r"(\d+) boot_hwid=(\d+)")
    check(len(boot) == int(cpus > 1) and all(n == cpus for n, _ in boot), "incorrect CPU startup")
    exits = [s for s in lines if s.startswith("GLENDA:TRACE t=1 a=1003 ")]
    check(len(exits) == 1 and re.fullmatch(
        r"GLENDA:TRACE t=1 a=1003 b=0x1 c=0x0 d=0x[0-9a-f]+", exits[0]), "bad exit")
    ordered = [f"GLENDA:DISPATCH_SET cpus={cpus} first=0 offline=256",
               "GLENDA:IMAGE slot=1 pid=1 kind=0 path=/relay detail=",
               "RELAY_DONE", exits[0], f"GLENDA:CPU_RETIRED count={cpus}",
               "GLENDA:FLUSH status=0", "GLENDA:ENVIRONMENT_REAPED"]
    check([s for s in lines if s.startswith(("GLENDA:DISPATCH_SET ", "GLENDA:IMAGE ", "RELAY_DONE",
                                            "GLENDA:TRACE t=1 a=1003 ", "GLENDA:CPU_RETIRED ",
                                            "GLENDA:FLUSH ", "GLENDA:ENVIRONMENT_REAPED"))] == ordered,
          "missing or reordered lifecycle")
    data = workload(lines, cpus)
    online = set(range(cpus))
    stats = counters(lines, cpus, f"fill{limit}2", False)
    channels = drain(lines, online, 2, 4)
    intervals(lines, online, channels, stats["by_cpu"], None)
    account = records(lines, "ACCOUNT", "switches sleep_ticks idle_ticks wait_ticks", online)
    for cpu, row in enumerate(stats["by_cpu"]):
        a = account[cpu]
        check(row["user_ns"] and row["system_ns"] and row["entries"] >= row["calls"] + row["timers"]
              and 0 < a["switches"] <= row["dispatch"] and
              a["sleep_ticks"] == a["idle_ticks"] + a["wait_ticks"], "invalid CPU activity")
        row.update(a)
    return dict(**data, accounting=stats, channels=channels, overlap=overlap(lines, cpus, data),
                refill=refill(lines, limit, stats["services"]))


def check_mutations(lines, arch, cpus, limit):
    # Bypass file hashes deliberately so the semantic checks must reject every edit.
    index = next(i for i, s in enumerate(lines) if s.startswith("RELAY_THREAD 2 0 "))
    original = lines[index]
    cases = [lines[:index] + lines[index + 1:], lines[:index] + [original] + lines[index:]]
    for column, value in ((3, 0), (6, 0), (7, cpus), (12, N - 1), (13, N - 1),
                          (14, 0), (15, 65537), (16, 0), (16, 1 << 63)):
        words = original.split()
        words[column] = str(value)
        cases.append(lines[:index] + [" ".join(words)] + lines[index + 1:])
    for prefix in ("GLENDA:CPU_DRAIN ", "GLENDA:CPU_RETIRED ", "GLENDA:CPU_REFILL ", "GLENDA:CPU_SPAN "):
        cases.append([s for s in lines if not s.startswith(prefix)])
    for i, bad in enumerate(cases):
        try:
            inspect(bad, arch, cpus, limit)
        except RuntimeError:
            continue
        raise RuntimeError(f"accepted mutation {i}")


def replay(out, negative=False):
    config = json.loads((out / "inputs.json").read_text())
    arch = config["arch"]
    check(config["source"] == digest(SOURCE) and config["app"] == digest(out / "relay") and
          config["launcher"] == digest(SOURCE.with_name("run.py")), "changed source, app or launcher")
    check(config["machine"] == list(MACHINES[arch]) and config["accelerator"] == "tcg" and
          config["memory_mib"] == 2048, "incorrect platform")
    events = [json.loads(line) for line in (out / "events.jsonl").read_text().splitlines()]
    schedule = list(jobs(config))
    check(len(events) == len(schedule) == len(list(out.glob("*.log"))), "wrong trial count")
    runs = []
    groups = defaultdict(list)
    last = 0
    for event, (name, cpus, limit) in zip(events, schedule):
        path = out / name
        check(event["name"] == name and event["sha256"] == digest(path) and
              last <= event["start_ns"] < event["stop_ns"], "modified or overlapping trial")
        last = event["stop_ns"]
        lines = path.read_text(errors="replace").splitlines()
        row = inspect(lines, arch, cpus, limit)
        if negative:
            check_mutations(lines, arch, cpus, limit)
        runs.append(dict(event=event, cpus=cpus, **row))
        groups[cpus, limit].append(row)
    comparisons = []
    for (cpus, limit), rows in sorted(groups.items()):
        stats = dict(cpus=cpus, refill=limit,
                     median_per_s=median(r["throughput"]["handoffs_per_s"] for r in rows),
                     median_iteration_ns={p: median(r["latency"]["iteration_ns"][p] for r in rows)
                                          for p in ("p50", "p99", "p999")})
        if (cpus, 1) in groups:
            baseline = groups[cpus, 1]
            stats["median_rate_ratio_to_refill1"] = median(
                a["throughput"]["elapsed_ns"] / b["throughput"]["elapsed_ns"]
                for a, b in zip(baseline, rows))
        comparisons.append(stats)
    return dict(inputs=config, comparisons=comparisons, runs=runs)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--arch", choices=MACHINES)
    p.add_argument("--image", type=Path)
    p.add_argument("--root", type=Path, default=BASE)
    p.add_argument("--mirror", type=Path, default=BASE.parent / "selfhost-apk")
    p.add_argument("--cpus", type=int, nargs="+", choices=COUNTS, default=list(COUNTS))
    p.add_argument("--refill", type=int, nargs="+", choices=LIMITS, default=[1, 4, 8])
    p.add_argument("--rounds", type=int, choices=range(1, 21), default=1)
    p.add_argument("--min-memory-gib", type=int, default=5)
    p.add_argument("--min-swap-gib", type=int, default=0)
    p.add_argument("--negative", action="store_true", help="also verify rejection of modified records")
    group = p.add_mutually_exclusive_group(required=True)
    group.add_argument("--report", type=Path)
    group.add_argument("--replay", type=Path)
    args = p.parse_args()
    out = args.report or args.replay
    if args.report:
        if not args.arch or not args.image:
            p.error("--report requires --arch and --image")
        capture(args)
    result = replay(out, args.negative)
    summary = out / "summary.json"
    data = json.dumps(result, indent=2) + "\n"
    if args.report:
        summary.write_text(data)
    else:
        check(summary.read_text() == data, "changed evidence")
    print(json.dumps(result["comparisons"], indent=2))


if __name__ == "__main__":
    main()
