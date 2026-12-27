#!/usr/bin/env python3
"""Rotate a pinned Linux thread per CPU, measuring actual overlapping user spans."""
import argparse
import json
from pathlib import Path
import re
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from run import (BASE, HERE, MACHINES, build, check, check_amd64_aps,  # noqa: E402
                 check_loongarch_aps, check_remote_calls, digest, launch)
from qemu_platform import firmware_paths, parse_cpus  # noqa: E402
from receipts import default_refill, drain, records, refill  # noqa: E402
from words import compiler_runtime  # noqa: E402

SOURCE = HERE / "wide.c"
STEPS = 16_000_000
LIMITS = (1, 2, 4, 8, "auto")


def schedule(meta):
    counts, limits, rounds = meta["cpus"], meta["limits"], meta["rounds"]
    check(meta["arch"] in MACHINES and type(rounds) is int and 1 <= rounds <= 20,
          "invalid experiment")
    for group, accepted in ((counts, range(1, 65)), (limits, LIMITS)):
        check(group and len(set(group)) == len(group) and
              all(n in accepted and (type(n) is int or n == "auto") for n in group),
              "invalid experiment group")
    check(meta.get("order", 1) in (1, 2), "unknown trial order")
    for r in range(rounds):
        for i in range(len(counts)):
            index = (i + r) % len(counts)
            n = counts[index]
            # Rotate which machine boots first, independently reverse
            # the sweep at every topology on alternate trials.
            direction = (index if meta.get("order") == 2 else i) + r
            for limit in (limits if direction % 2 == 0 else limits[::-1]):
                yield r, n, limit, f"{r}-{n}-{limit}.log"


def extract(lines, prefix, pattern):
    rows = []
    for line in lines:
        if line.startswith(prefix):
            m = re.fullmatch(pattern, line[len(prefix):])
            check(m, f"bad {prefix} record")
            row = [int(text, 0) for text in m.groups()]
            check(all(0 <= n < 1 << 64 for n in row), f"overflow in {prefix}")
            rows.append(row)
    return rows


def parse(lines, arch, n, limit):
    check(arch in MACHINES and 1 <= n <= 64 and limit in LIMITS, "invalid topology")
    check(not any(line.startswith(("GLENDA:FAIL", "GLENDA:FAULT ", "GLENDA:EXCEPTION",
                                   "GLENDA:STOP_FAILED", "GLENDA:BLOCK_ERROR")) for line in lines),
          "guest failure")
    check([s.endswith(f" cpus={n}") for s in lines if s.startswith("root=")] == [True],
          "incorrect boot topology")
    check_remote_calls(lines, n, "rotation")
    if arch == "x86_64":
        check_amd64_aps(lines, n, "rotation")
    elif arch == "loongarch64":
        check_loongarch_aps(lines, n)
    online = extract(lines, "online=", r"(\d+) boot_hwid=(\d+)")
    check(len(online) == int(n > 1) and all(k == n for k, _ in online), "CPU startup")
    rows = extract(lines, "SMP_ROTATE ", r"(\d+) (\d+) (\d+) (\d+) (\d+) (\d+)")
    check(len(rows) == n and len({r[1] for r in rows}) == n, "missing or duplicate thread")
    for i, (slot, tid, a, b, x, y) in enumerate(rows):
        check(i == slot == a and b == (a + 1) % n and 0 < tid < 1 << 31 and
              x == i + 1 + STEPS * (a + 1) and y == i + 1 + STEPS * (b + 1),
              "incorrect affinity, migration or arithmetic")
    result = extract(lines, "SMP_ROTATED ", r"(\d+) (\d+) (\d+) (\d+) (\d+)")
    check(len(result) == 1 and result[0][:3] == [n, (1 << n) - 1, STEPS] and
          result[0][3] < result[0][4], "wrong mask, operation count or guest time")
    order = [f"GLENDA:DISPATCH_SET cpus={n} first=0 offline=256",
             "SMP_ROTATED " + " ".join(map(str, result[0])), f"GLENDA:CPU_RETIRED count={n}",
             "GLENDA:FLUSH status=0", "GLENDA:ENVIRONMENT_REAPED"]
    markers = tuple(k.split()[0] for k in order)
    check([s for s in lines if s.startswith(markers)] == order,
          "incomplete or reordered shutdown")
    begin, end, retired = map(lines.index, order[:3])
    for i, line in enumerate(lines):
        if line.startswith("SMP_ROTATE "):
            check(begin < i < end, "misplaced rotation result")
        if line.startswith(("GLENDA:CPU_SPAN ", "GLENDA:CPU_OVERLAP ", "GLENDA:CPU_REFILL ")):
            check(end < i < retired, "misplaced CPU evidence")
    cpus = set(range(n))
    details = drain(lines, cpus, 2, 4)
    work = records(lines, "WORK", "entries calls services dispatch timers", cpus)
    times = records(lines, "TIME", "user_ns system_ns idle_ns policy_wait_ns idle_ipi user_ipi", cpus)
    account = records(lines, "ACCOUNT", "switches sleep_ticks idle_ticks wait_ticks", cpus)
    for i in cpus:
        w, t, a = work[i], times[i], account[i]
        check(w["dispatch"] > 0 and w["entries"] >= w["timers"] + w["calls"] and
              t["user_ns"] > 0 and 0 < a["switches"] <= w["dispatch"] and
              a["sleep_ticks"] == a["idle_ticks"] + a["wait_ticks"],
              "CPU missing real execution or accounting")
    if limit == "auto":
        limit = default_refill(lines, n)
    else:
        check(not any(s.startswith("GLENDA:CPU_AUTO_REFILL") for s in lines),
              "explicit refill limit ignored")
    extra = refill(lines, limit, sum(w["services"] for w in work.values()))
    spans = extract(lines, "GLENDA:CPU_SPAN ",
                    r"cpu=(\d+) slot=(\d+) tid=(\d+) decision=(\d+) root=(0x[0-9a-f]+) start=(\d+) end=(\d+)")
    width = len(spans)
    check(1 <= width <= n and extract(lines, "GLENDA:CPU_OVERLAP ", r"width=(\d+)") == [[width]],
          "overlap count")
    for i in range(4):
        check(len({s[i] for s in spans}) == width, "duplicate witness")
    tids = {r[1] for r in rows}
    for cpu, slot, tid, decision, root, start, end in spans:
        check(cpu in cpus and 1 <= slot <= n and tid in tids and decision >> 8 and
              decision & 255 == cpu and root and root == spans[0][4] and
              root % 4096 == 0 and start < end, "unbound user interval")
    common = min(s[6] for s in spans) - max(s[5] for s in spans)
    check(common > 0, "disjoint user intervals")
    return dict(width=width, common_ticks=common, boot_hwid=online[0][1] if online else None,
                guest_ns=result[0][4] - result[0][3], refill=extra,
                executors=sum(w["services"] > 0 for w in work.values()),
                dispatched=sum(w["dispatch"] for w in work.values()),
                remote=sum(q["remote"] for q in details), issued=sum(q["issued"] for q in details),
                timers=sum(w["timers"] for w in work.values()),
                user_ns=sum(t["user_ns"] for t in times.values()),
                system_ns=sum(t["system_ns"] for t in times.values()),
                work=[dict(cpu=i, **work[i], **times[i]) for i in range(n)], witnesses=spans)


def replay(out):
    meta = json.loads((out / "inputs.json").read_text())
    check(meta["source"] == digest(SOURCE) and meta["app"] == digest(out / "wide"), "changed probe")
    results = []
    for r, n, limit, name in schedule(meta):
        path = out / name
        row = parse(path.read_text(errors="replace").splitlines(), meta["arch"], n, limit)
        results.append(dict(trial=r, cpus=n, limit=limit, log=digest(path), **row))
    check(len(list(out.glob("*.log"))) == len(results), "extra log")
    return dict(inputs=meta, runs=results)


def capture(args, out):
    arch = args.arch
    root = args.root / arch
    disk = root / "base.ext4"
    fw = firmware_paths(arch)
    out.mkdir(parents=True)
    app = out / "wide"
    with tempfile.TemporaryDirectory() as td:
        runtime = [] if arch == "x86_64" else compiler_runtime(args.mirror, args.root, arch, Path(td))
        build(root / "probe-sysroot", app, arch, SOURCE, runtime=runtime)
        libs = [digest(lib) for lib in runtime]
    meta = dict(arch=arch, cpus=args.cpus, limits=args.limits, rounds=args.rounds,
                source=digest(SOURCE), app=digest(app), compiler_runtime=libs,
                image=digest(args.image), disk=digest(disk), firmware=[digest(path) for path in fw])
    if args.order == 2:
        meta["order"] = 2
    (out / "inputs.json").write_text(json.dumps(meta, indent=2) + "\n")
    for r, n, limit, name in schedule(meta):
        while args.min_memory_gib and int(re.search(
                r"MemAvailable:\s+(\d+)", Path("/proc/meminfo").read_text())[1]
        ) <= args.min_memory_gib << 20:
            time.sleep(4)
        path = out / name
        extra = () if limit == "auto" else (f"glenda.smp.refill={limit}",)
        launch(args.image, disk, app, n, path, arch, extra=extra)
        row = parse(path.read_text(errors="replace").splitlines(), arch, n, limit)
        print(arch, r, n, limit, row["width"], row["guest_ns"], flush=True)
    check(meta["image"] == digest(args.image) and meta["disk"] == digest(disk) and
          meta["firmware"] == [digest(path) for path in fw], "input media changed")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--arch", choices=MACHINES)
    p.add_argument("--image", type=Path)
    p.add_argument("--root", type=Path, default=BASE)
    p.add_argument("--mirror", type=Path, default=HERE.parents[1] / "target/selfhost-apk")
    p.add_argument("--cpus", nargs="+", type=parse_cpus, default=[3, 8, 16, 32, 64])
    p.add_argument("--limits", nargs="+", type=lambda s: s if s == "auto" else int(s),
                   choices=LIMITS, default=[1, "auto"])
    p.add_argument("--rounds", type=int, default=1)
    p.add_argument("--order", type=int, choices=(1, 2), default=2,
                   help="use 1 to reproduce the initial sweep, 2 to reverse every topology")
    p.add_argument("--min-memory-gib", type=int, default=6)
    group = p.add_mutually_exclusive_group(required=True)
    group.add_argument("--report", type=Path)
    group.add_argument("--replay", type=Path)
    args = p.parse_args()
    out = args.report or args.replay
    if args.report:
        if not args.arch or not args.image:
            p.error("--report requires --arch and --image")
        capture(args, out)
    data = json.dumps(replay(out), indent=2) + "\n"
    if args.report:
        (out / "summary.json").write_text(data)
    else:
        check((out / "summary.json").read_text() == data, "changed evidence")
        print(data, end="")


if __name__ == "__main__":
    main()
