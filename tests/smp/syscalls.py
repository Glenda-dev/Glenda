#!/usr/bin/env python3
"""Run and replay the oversubscribed SMP Linux syscall and migration probe."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from run import (BASE, COUNTS, HERE, MACHINES, build, check, check_amd64_aps,  # noqa: E402
                 check_loongarch_aps, check_remote_calls, digest, launch, qemu_command)

FIELDS = ("cpu", "entries", "calls", "services", "dispatch", "timers")
SOURCE = HERE / "syscalls.c"


def guest(line, cpus, offline=None, directed=False, remote=False):
    if remote:
        line, marker, count = line.partition(" remote=")
        check(marker and count == "16" and directed, "missing remote affinity")
    line, marker, targets = line.partition(" affinity=")
    check(bool(marker) == directed, "unexpected affinity format")
    m = re.fullmatch(
        r"SMP_SYSCALLS workers=(\d+) rounds=(\d+) visits=(\d+) sum=(\d+) woken=(\d+) "
        r"elapsed_ns=(\d+) tids=(\d+(?:,\d+)*) masks=(\d+(?:,\d+)*)", line)
    check(m, "missing guest syscall results")
    workers, rounds, visits, total, woken, elapsed = map(int, m.groups()[:6])
    tids, masks = ([int(n) for n in field.split(",")] for field in m.groups()[6:])
    check(workers == 2 * cpus and rounds == 128, "wrong load")
    check(visits == workers * rounds and 2 * total == visits * (workers + 1),
          "lost or repeated shared updates")
    check(elapsed > 0 and 0 < woken <= workers, "no clock or futex progress")
    check(len(tids) == len(set(tids)) == len(masks) == workers and min(tids) > 1,
          "missing or repeated worker TID")
    expected = ((1 << cpus) - 1) ^ (0 if offline is None else 1 << offline)
    seen = 0
    for mask in masks:
        check(0 < mask < 1 << cpus, "invalid getcpu result")
        seen |= mask
    check(seen == expected, "not all CPUs observed by users")
    migrated = [tid for tid, mask in zip(tids, masks) if mask.bit_count() > 1]
    check(expected.bit_count() == 1 or migrated, "no single TID observed on multiple CPUs")
    row = dict(workers=workers, rounds=rounds, visits=visits, total=total, woken=woken,
               elapsed_ns=elapsed, tids=tids, masks=masks, migrated=migrated)
    if directed:
        check(re.fullmatch(r"\d+(?:,\d+)*", targets), "invalid directed migration")
        choices = [divmod(int(n), 256) for n in targets.split(",")]
        online = [i for i in range(cpus) if expected & (1 << i)]
        check(len(choices) == workers, "missing directed migrations")
        for (source, dest), mask in zip(choices, masks):
            check(source in online and dest == online[(online.index(source) + 1) % len(online)]
                  and mask & (1 << source) and mask & (1 << dest), "wrong directed CPU")
        row["affinity"] = [list(pair) for pair in choices]
    if remote:
        row["remote"] = int(count)
    return row


def cpu_work(lines, cpus, offline=None):
    pattern = "GLENDA:CPU_WORK " + " ".join(name + r"=(\d+)" for name in FIELDS)
    records = {}
    for line in lines:
        if line.startswith("GLENDA:CPU_WORK"):
            m = re.fullmatch(pattern, line)
            check(m, "malformed CPU work record")
            row = dict(zip(FIELDS, map(int, m.groups())))
            cpu = row["cpu"]
            check(cpu < cpus and cpu != offline and cpu not in records, "duplicate or offline CPU")
            check(all(row[k] for k in FIELDS[1:-1]), "CPU did not perform every operation")
            check(row["timers"] <= row["entries"], "more preemptions than entries")
            records[cpu] = row
    check(len(records) == cpus - int(offline is not None), "missing CPU work")
    check(sum(row["timers"] for row in records.values()) > 0, "no local timer preemption")
    return [records[i] for i in range(cpus) if i != offline]


def parse(log, arch, cpus, offline=None, directed=False, remote=False):
    lines = log.read_text(errors="replace").splitlines()
    roots = [s for s in lines if s.startswith("root=")]
    check(len(roots) == 1 and roots[0].endswith(f" cpus={cpus}"), "wrong boot CPU count")
    online = [s for s in lines if s.startswith("online=")]
    check(len(online) == int(cpus > 1), "unexpected online count")
    if online:
        m = re.fullmatch(rf"online={cpus} boot_hwid=(\d+)", online[0])
        check(m and int(m[1]) < (cpus if arch == "riscv64" else 1), "wrong boot hart")
    if arch == "x86_64":
        check_amd64_aps(lines, cpus, log)
    if arch == "loongarch64":
        check_loongarch_aps(lines, cpus)
    check_remote_calls(lines, cpus, log)
    check(not any(line.startswith(("GLENDA:FAIL", "GLENDA:EXCEPTION", "GLENDA:FAULT "))
                  for line in lines), "guest fault")
    n = cpus - int(offline is not None)
    dispatch = f"GLENDA:DISPATCH_SET cpus={n} first=0 offline={256 if offline is None else offline}"
    check(lines.count(dispatch) == lines.count(f"GLENDA:CPU_RETIRED count={n}") == 1,
          "incorrect scheduling or retirement mask")
    output = [s for s in lines if s.startswith("SMP_SYSCALLS")]
    check(len(output) == 1, "guest did not complete exactly once")
    flush, done = "GLENDA:FLUSH status=0", "GLENDA:ENVIRONMENT_REAPED"
    check(lines.count(flush) == lines.count(done) == 1
          and lines.index(output[0]) < lines.index(flush) < lines.index(done), "unclean exit")
    return dict(cpus=cpus, **guest(output[0], cpus, offline, directed, remote), work=cpu_work(lines, cpus, offline),
                log_sha256=digest(log), evidence=[s for s in lines if s.startswith((
                    "root=", "online=", "GLENDA:AP ", "GLENDA:AP_RETIRED", "GLENDA:SIPI_RETIRED",
                    "GLENDA:CALL_REMOTE ", "GLENDA:DISPATCH_SET ", "GLENDA:CPU_", "SMP_SYSCALLS", flush, done))])


def replay(directory):
    meta = json.loads((directory / "inputs.json").read_text())
    arch = meta["arch"]
    counts = meta["cpus"]
    check(arch in MACHINES and meta["rounds"] > 0 and counts and len(set(counts)) == len(counts)
          and all(n in COUNTS for n in counts), "invalid machine or CPU counts")
    rows = [dict(round=i, **parse(directory / f"round-{i}-{n}.log", arch, n, meta.get("offline"),
                                  meta.get("directed", False), meta.get("remote", False)))
            for i in range(meta["rounds"]) for n in counts]
    return dict(inputs=meta, runs=rows)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=MACHINES)
    parser.add_argument("--image", type=Path)
    parser.add_argument("--root", type=Path)
    parser.add_argument("--sysroot", type=Path)
    parser.add_argument("--cpus", type=int, nargs="+", choices=COUNTS, default=COUNTS)
    parser.add_argument("--rounds", type=int, default=1)
    parser.add_argument("--offline", type=int)
    parser.add_argument("--report", type=Path)
    parser.add_argument("--replay", type=Path)
    parser.add_argument("--min-memory-gib", type=int, default=0)
    args = parser.parse_args()
    if args.replay:
        print(json.dumps(replay(args.replay), indent=2))
        return
    if (not args.arch or not args.image or not args.report or args.rounds < 1
            or len(set(args.cpus)) != len(args.cpus) or args.min_memory_gib < 0):
        parser.error("provide --arch, --image, --report and a valid run size")
    if args.offline is not None and (min(args.cpus) < 2 or not 0 <= args.offline < min(args.cpus)):
        parser.error("--offline must leave at least one CPU and select a present CPU")
    root = args.root or BASE / args.arch / "base.ext4"
    sysroot = args.sysroot or BASE / args.arch / "probe-sysroot"
    check(args.image.is_file() and root.is_file(), "missing ESP or Alpine base")
    args.report.mkdir(parents=True)
    with tempfile.TemporaryDirectory() as tmp:
        apps = {}
        for n in args.cpus:
            source = Path(tmp) / f"syscalls-{n}.c"
            source.write_text(f"#define WORKERS {2*n}\n" + SOURCE.read_text())
            apps[n] = Path(tmp) / f"syscalls-{n}"
            build(sysroot, apps[n], args.arch, source)
        meta = dict(arch=args.arch, offline=args.offline, rounds=args.rounds, directed=True, remote=True,
                    cpus=args.cpus, root=digest(root),
                    image=digest(args.image), app={n: digest(f) for n, f in apps.items()},
                    source=digest(SOURCE), accel="tcg", machine=MACHINES[args.arch][0],
                    cpu=MACHINES[args.arch][1], memory_mib=2048,
                    qemu=subprocess.check_output([*qemu_command(args.arch), "--version"],
                                                 text=True).splitlines()[0])
        (args.report / "inputs.json").write_text(json.dumps(meta, indent=2) + "\n")
        for i in range(args.rounds):
            for n in args.cpus:
                while args.min_memory_gib and int(re.search(r"MemAvailable:\s+(\d+)",
                    Path("/proc/meminfo").read_text())[1]) <= args.min_memory_gib << 20:
                    time.sleep(5)
                log = args.report / f"round-{i}-{n}.log"
                launch(args.image, root, apps[n], n, log, args.arch, offline=args.offline)
                row = parse(log, args.arch, n, args.offline, True, True)
                print(i, n, row["elapsed_ns"], row["migrated"], flush=True)
    (args.report / "summary.json").write_text(json.dumps(replay(args.report), indent=2) + "\n")


if __name__ == "__main__":
    main()
