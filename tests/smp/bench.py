#!/usr/bin/env python3
"""Fixed-work SMP trials under TCG. See bench.md for scope and commands."""

import argparse
from collections import defaultdict
import json
import os
from pathlib import Path
import re
import subprocess as sp
import sys
import time

sys.dont_write_bytecode = True
from run import BASE, COUNTS, MACHINES, build, check, digest, launch, qemu_command  # noqa: E402
from qemu_platform import firmware_paths  # noqa: E402
from bench_report import aggregate, inspect, options  # noqa: E402

SOURCE = Path(__file__).with_suffix(".c")
MODES = ("on2", "off2", "on1", "off1", "base2", "single2", "poll20-2", "poll80-2",
         "retry2", "resume2", "each2", "tick2", "fair2", "negative2", "ordinary2",
         "service2", "work2", "both2", "fill1-2", "fill2-2", "fill4-2", "fill8-2")


def plan(config):
    counts, modes = config["cpus"], config["modes"]
    if "handoff" in config:
        check(config["handoff"] == "token-only" and not config["legacy"]
              and not any(m in ("retry2", "resume2") for m in modes),
              "token-only mode cannot validate a registered wake")
    check(config["arch"] in MACHINES and type(config["rounds"]) is int
          and config["rounds"] > 0, "bad architecture or rounds")
    for group, allowed in ((counts, COUNTS), (modes, MODES)):
        check(group and len(group) == len(set(group)) and set(group) <= set(allowed),
              "invalid or duplicate configuration")
    if "checked" in config:
        check(type(config["checked"]) is bool and not config["legacy"], "invalid checked build")
    if config["legacy"]:
        check(config["smoke"] and modes == ["on2"], "legacy image can only run a smoke test")
    if not config["smoke"]:
        check(config["rounds"] >= 5 and set(counts) == set(COUNTS)
              and {"on2", "off2"} <= set(modes), "incomplete fixed-work sweep")
    jobs = []
    for r in range(config["rounds"]):
        # Rotate CPU count and alternate mode order for the same point.
        for i in range(len(counts)):
            j = (i + r) % len(counts)
            for mode in (modes if (j + r) % 2 == 0 else modes[::-1]):
                jobs.append((r, counts[j], mode))
    return jobs


def report(directory):
    meta = json.loads((directory / "inputs.json").read_text())
    check(meta["source"] == digest(SOURCE) and meta["app"] == digest(directory / "bench"),
          "payload changed")
    jobs = plan(meta)
    events = [json.loads(line) for line in (directory / "events.jsonl").read_text().splitlines()]
    check(len(events) == len(jobs) == len(list(directory.glob("*.log"))), "trial count")
    trials, records = defaultdict(list), []
    last = 0
    for (r, count, mode), event in zip(jobs, events):
        name = f"round-{r}-{count}-{mode}.log"
        check(name == event["name"] and last <= event["start_ns"] < event["stop_ns"],
              "overlapping or reordered runs")
        last = event["stop_ns"]
        row, raw = inspect(directory / name, meta["arch"], count, mode, meta["legacy"],
                           bool({"retry2", "resume2"} & set(meta["modes"])),
                           checked=meta.get("checked"), token_only=meta.get("handoff") == "token-only")
        check(row["log"] == event["sha256"], "log mismatch")
        trials[mode, count].append((row, raw))
        records.append(dict(event=event, **row))
    unmeasured = ["physical CPU cycles and instructions", "maximum IRQ-off interval",
                  "physical cache and NUMA topology", "physical CPU frequency policy"]
    if "each2" not in meta["modes"] or "on2" not in meta["modes"]:
        unmeasured.append("interrupt coalescing")
    if "checked" in meta:
        if not meta["checked"]:
            unmeasured.append("checked build")
        unmeasured.append("in-guest fault injection")
    else:
        unmeasured.append("checked build and fault injection")
    if meta.get("handoff") == "token-only":
        unmeasured.append("forced wait and wake latency")
    return dict(inputs=meta, runs=records, fixed_work=None if meta["smoke"] else aggregate(trials),
                unmeasured=unmeasured)


def capture(args):
    out = args.report
    if args.smoke:
        args.rounds = args.rounds or 1
    elif args.rounds is None:
        args.rounds = 5
    config = dict(arch=args.arch, rounds=args.rounds, cpus=args.cpus, modes=args.modes,
                  smoke=args.smoke, legacy=args.legacy)
    if args.token_only:
        config["handoff"] = "token-only"
    if args.checked or not args.legacy:
        config["checked"] = args.checked
    jobs = plan(config)
    root = args.root / args.arch
    base = root / "base.ext4"
    check(args.image and args.image.is_file() and base.is_file(), "missing disk")
    out.mkdir(parents=True)
    app = out / "bench"
    build(root / "probe-sysroot", app, args.arch, SOURCE)
    compiler = "gcc" if args.arch == "x86_64" else "clang"
    fw = firmware_paths(args.arch)
    config.update(source=digest(SOURCE), app=digest(app), image=digest(args.image),
                  root=digest(base), firmware=[digest(path) for path in fw],
                  compiler=sp.check_output([compiler, "--version"], text=True).splitlines()[0],
                  flags="-O2 -static", launcher=digest(SOURCE.with_name("run.py")),
                  qemu=sp.check_output([*qemu_command(args.arch), "--version"],
                                       text=True).splitlines()[0],
                  machine=MACHINES[args.arch], accelerator="tcg", ram_mib=2048,
                  allowed_host_cpus=sorted(os.sched_getaffinity(0)))
    (out / "inputs.json").write_text(json.dumps(config, indent=2) + "\n")
    with (out / "events.jsonl").open("x") as events:
        for r, count, mode in jobs:
            while args.min_memory_gib and int(re.search(
                    r"MemAvailable:\s+(\d+)", Path("/proc/meminfo").read_text())[1]
            ) <= args.min_memory_gib << 20:
                time.sleep(5)
            check(sorted(os.sched_getaffinity(0)) == config["allowed_host_cpus"],
                  "host affinity changed")
            log = out / f"round-{r}-{count}-{mode}.log"
            start = time.monotonic_ns()
            launch(args.image, base, app, count, log, args.arch, extra=options(mode))
            stop = time.monotonic_ns()
            row, _ = inspect(log, args.arch, count, mode, args.legacy,
                             bool({"retry2", "resume2"} & set(args.modes)),
                             checked=config.get("checked"), token_only=args.token_only)
            event = dict(name=log.name, start_ns=start, stop_ns=stop, sha256=row["log"])
            print(json.dumps(event), file=events, flush=True)
            print(log.name, "ok", flush=True)
    check(config["image"] == digest(args.image) and config["root"] == digest(base)
          and config["firmware"] == [digest(path) for path in fw], "input media changed")
    (out / "summary.json").write_text(json.dumps(report(out), indent=2) + "\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=MACHINES, default="x86_64")
    parser.add_argument("--image", type=Path)
    parser.add_argument("--root", type=Path, default=BASE)
    parser.add_argument("--rounds", type=int)
    parser.add_argument("--cpus", type=int, nargs="+", choices=COUNTS, default=list(COUNTS))
    parser.add_argument("--modes", nargs="+", choices=MODES, default=["on2", "off2"])
    parser.add_argument("--min-memory-gib", type=int, default=5)
    parser.add_argument("--smoke", action="store_true")
    parser.add_argument("--legacy", action="store_true")
    parser.add_argument("--token-only", action="store_true",
                        help="measure transferred tokens even when no participant had to block")
    parser.add_argument("--checked", action="store_true",
                        help="require a debug-assertions image and the full per-CPU grant audit")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--report", type=Path)
    mode.add_argument("--replay", type=Path)
    args = parser.parse_args()
    if args.replay:
        expected = json.loads((args.replay / "summary.json").read_text())
        check(expected == report(args.replay), "benchmark replay mismatch")
        print("benchmark replay passed")
    else:
        capture(args)


if __name__ == "__main__":
    main()
