#!/usr/bin/env python3
"""Run and replay host IPC timings. Raw inputs remain in the local output directory."""

import argparse
import gzip
import hashlib
import json
import os
from pathlib import Path
import re
import resource
from statistics import median
import subprocess as sp

ROUNDS, WARM, COUNT = 5, 512, 4096
MODES = ("short", "call", "queue", "fallback", "pre_take")
MICRO = (*MODES, "miss", "check_flight", "clock_pair", "lookup_pair", "lease",
         "copy_record", "clear_control_and_copy")
FIELDS = ("prepare", "send", "notify_receiver", "handoff_receiver", "decode",
          "reply", "notify_caller", "handoff_caller", "finish", "total")
PERCENT = (500, 950, 990, 999)


def require(condition, message):
    if not condition:
        raise ValueError(message)


def sha(data):
    return hashlib.sha256(data).hexdigest()


def sources():
    paths = sorted(Path("kernel/core/src").rglob("*.rs"))
    require(paths, "run at repository root")
    return sha("".join(f"{p} {sha(p.read_bytes())}\n" for p in paths).encode())


def topology(cpu):
    root = Path(f"/sys/devices/system/cpu/cpu{cpu}")
    require(cpu in os.sched_getaffinity(0), "CPU not available")
    def read(key):
        f = root / key
        return f.read_text().strip() if f.exists() else None
    return dict(cpu=cpu, package=read("topology/physical_package_id"),
                core=read("topology/core_id"), siblings=read("topology/thread_siblings_list"),
                llc=read("cache/index3/shared_cpu_list"),
                node=next((f.name for f in root.glob("node[0-9]*")), None),
                governor=read("cpufreq/scaling_governor"))


def schedule(cpus):
    cases = [(peer, mode) for peer in cpus for mode in MODES
             if mode != "short" or peer == cpus[0]]
    for r in range(ROUNDS):
        order = cases if r % 2 == 0 else cases[::-1]
        shift = (r * 3) % len(cases)
        yield r, order[shift:] + order[:shift]


def measure(out, cpus):
    topo = [topology(c) for c in cpus]
    require(len(cpus) >= 2 and len({t["siblings"] for t in topo}) == len(cpus),
            "select distinct physical cores")
    model = next(line.split(":", 1)[1].strip() for line in Path("/proc/cpuinfo").read_text().splitlines()
                 if line.startswith("model name"))
    meta = dict(model=model, kernel=os.uname().release, topology=topo,
                rustc=(out / "compiler.txt").read_text().splitlines()[0],
                core=sources(), probe=sha(Path(__file__).with_suffix(".rs").read_bytes()),
                rounds=ROUNDS, warmup=WARM, measured=COUNT, rows=[])
    pin = ["taskset", "-c", str(cpus[0])]
    for r, order in schedule(cpus):
        print(f"Round {r+1}/{ROUNDS}", flush=True)
        bench = sp.check_output([*pin, out / "micro", "--bench", "--test-threads=1"], timeout=180)
        (out / f"micro-{r}.txt").write_bytes(bench)
        for peer, mode in order:
            cmd = [*pin, out / "ping", mode, str(cpus[0]), str(peer), str(WARM), str(COUNT)]
            a = resource.getrusage(resource.RUSAGE_CHILDREN)
            raw = sp.check_output(cmd, timeout=60)
            b = resource.getrusage(resource.RUSAGE_CHILDREN)
            (out / f"{r}-{peer}-{mode}.gz").write_bytes(gzip.compress(raw, mtime=0))
            meta["rows"].append(dict(round=r, peer=peer, mode=mode, sha256=sha(raw),
                                     cpu_us=round(1e6 * (b.ru_utime-a.ru_utime+b.ru_stime-a.ru_stime)),
                                     voluntary=b.ru_nvcsw-a.ru_nvcsw, involuntary=b.ru_nivcsw-a.ru_nivcsw))
    require(meta["core"] == sources(), "core changed during benchmark")
    (out / "meta.json").write_text(json.dumps(meta, indent=2) + "\n")


def quantiles(values):
    data = sorted(values)
    return [data[(p * len(data) - 1) // 1000] for p in PERCENT]


def replay(out):
    meta = json.loads((out / "meta.json").read_text())
    require((meta["rounds"], meta["warmup"], meta["measured"]) == (ROUNDS, WARM, COUNT),
            "unexpected sample plan")
    cpus = [t["cpu"] for t in meta["topology"]]
    require(len(cpus) >= 2 and len(set(cpus)) == len(cpus), "unexpected CPUs")
    expected = [(r, p, m) for r, order in schedule(cpus) for p, m in order]
    rows = meta.pop("rows")
    require([(v["round"], v["peer"], v["mode"]) for v in rows] == expected, "wrong run order")
    micro = {k: [] for k in MICRO}
    for r in range(ROUNDS):
        text = (out / f"micro-{r}.txt").read_text()
        entries = re.findall(r"^test micro::(\w+) +\.\.\. bench: +([0-9,.]+) ns/iter", text, re.M)
        require(sorted(k for k, v in entries) == sorted(MICRO) and "test result: ok." in text,
                "wrong libtest results")
        for k, value in entries:
            micro[k].append(float(value.replace(",", "")))
    results = {}
    for peer, mode in [(peer, m) for r, peer, m in expected if r == 0]:
        samples, rounds = [], []
        for item in rows:
            if item["peer"] != peer or item["mode"] != mode:
                continue
            raw = gzip.decompress((out / f"{item['round']}-{peer}-{mode}.gz").read_bytes())
            require(sha(raw) == item["sha256"], "sample hash mismatch")
            first, *lines = raw.splitlines()
            batch = [tuple(map(int, line.split())) for line in lines]
            require(len(batch) == COUNT and all(len(row) == len(FIELDS) and min(row) >= 0
                    and sum(row[1:-1]) == row[-1] > 0 for row in batch), "invalid phase durations")
            wall = int(first)
            require(wall >= sum(row[-1] for row in batch), "overlapping requests")
            samples.extend(batch)
            rounds.append(dict(wall_ns=wall, total_ns=quantiles(row[-1] for row in batch),
                               ops_s=round(COUNT * 1e9 / wall), **item))
        results[f"{peer}-{mode}"] = dict(rounds=rounds,
            ns={key: quantiles(column) for key, column in zip(FIELDS, zip(*samples))},
            median_ops_s=median(r["ops_s"] for r in rounds))
    return dict(config=meta, percentiles=[p / 10 for p in PERCENT], micro_ns=micro, cases=results)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("out", type=Path)
    parser.add_argument("cpus", nargs="*", type=int)
    parser.add_argument("--replay", type=Path, help="compare with a saved public summary")
    opts = parser.parse_args()
    if opts.replay is None:
        measure(opts.out, opts.cpus)
    data = replay(opts.out)
    if opts.replay is None:
        (opts.out / "report.json").write_text(json.dumps(data, indent=2) + "\n")
    else:
        require(data == json.loads(opts.replay.read_text()), "summary mismatch")
    for key, case in data["cases"].items():
        print(key, case["ns"]["total"], case["median_ops_s"])
