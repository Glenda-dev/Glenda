#!/usr/bin/env python3
"""Replay original fixed-work trials before emitting a compact public record."""
import argparse
from collections import defaultdict
import json
from pathlib import Path
from statistics import median
import sys

sys.dont_write_bytecode = True
import bench  # noqa: E402
from bench_report import TOTAL, WORK, tails  # noqa: E402
from run import check, digest  # noqa: E402

SAMPLE = ("cpu_ns", "policy_wait_ns", "ipi", "local", "services", "deferred",
          "cpu_ns_per_completion", "policy_wait_ns_per_completion", "ipi_per_completion")
COUNTERS = ("issued", "posted", "received", "discarded", "turns", "drained", "remote",
            "dwell_ns", "polls", "hits", "spin_ns", "values", "direct", "notified", "changed",
            "parks", "sent", "merged", "service", "permits", "lookups", "empty", "possible",
            "preferred", "switches", "sleep_ticks", "idle_ticks", "wait_ticks")


def counters(windows):
    channels = [c for w in windows for c in w["channels"]]
    check(all(set(c) == set(channels[0]) for c in channels), "mixed counter schema")
    peak = {k: max(c[k] for c in channels) for k in
            ("batch", "work_high", "high", "turn_ns", "local_ns") if k in channels[0]}
    total = {k: sum(c[k] for c in channels) for k in COUNTERS if k in channels[0]}
    per_cpu = [{k: sum(w["by_cpu"][i][k] for w in windows)
                for k in ("entries", "calls", "dispatch", "services")}
               for i in range(len(windows[0]["by_cpu"]))]
    if "refill" in windows[0]:
        peak["selection_limit"] = windows[0]["refill"]["limit"]
        peak["selections"] = max(w["refill"]["peak"] for w in windows)
        for key in ("attempts", "accepted"):
            total["refill_" + key] = sum(w["refill"][key] for w in windows)
    return dict(median={k: median(w[k] for w in windows) for k in SAMPLE},
                counts=total, maximum=peak, by_cpu=per_cpu)


def sample_work(directory, runs, meta):
    # Diagnostic ablations are intentionally incomplete sweeps. Never
    # present their timing samples as a scaling curve.
    pooled = defaultdict(list)
    for run in runs:
        _, raw = bench.inspect(directory / run["event"]["name"], meta["arch"], run["cpus"],
                               run["mode"], checked=meta.get("checked"),
                               token_only=meta.get("handoff") == "token-only")
        for op in WORK:
            pooled[op].extend(raw[op])
    return {op: dict(median_per_s=median(r["work"][op]["throughput"]["per_s"] for r in runs),
                     latency_samples=len(pooled[op]), latency_ns=tails(pooled[op]))
            for op in WORK}


def compact(directory):
    original = directory / "summary.json"
    result = bench.report(directory)
    check(result == json.loads(original.read_text()), "report failed replay")
    meta = result["inputs"]
    check(not meta["legacy"], "no channel counters on legacy image")
    groups = defaultdict(list)
    for run in result["runs"]:
        groups[f'{run["mode"]}-{run["cpus"]}'].append(run)
    rows = {}
    for key, runs in sorted(groups.items()):
        check(len(runs) == meta["rounds"], "missing trial")
        work = (sample_work(directory, runs, meta) if meta["smoke"]
                else result["fixed_work"][key])
        if meta.get("handoff") == "token-only":
            work["handoff"]["actual_wakes"] = {
                section: [r["work"]["handoff"][section]["wakes"] for r in runs]
                for section in ("throughput", "timed")}
        rows[key] = dict(logs=[r["log"] for r in runs], work=work,
                         window=counters([r["window"] for r in runs]))
    return dict(inputs=meta, report_sha256=digest(original), boots=len(result["runs"]),
                completions_per_boot=TOTAL, unmeasured=result["unmeasured"], groups=rows)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directories", nargs="+", type=Path)
    args = parser.parse_args()
    records = {}
    for folder in args.directories:
        record = compact(folder)
        arch = record["inputs"]["arch"]
        check(arch not in records, "duplicate ISA in one publication")
        records[arch] = record
    check(len({r["inputs"]["image"] for r in records.values()}) == 1, "mixed images")
    print(json.dumps(dict(sorted(records.items())), indent=2, allow_nan=False))


if __name__ == "__main__":
    main()
