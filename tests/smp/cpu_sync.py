#!/usr/bin/env python3
"""Exercise the same musl binary with local calls enabled and disabled.

python3 -B tests/smp/cpu_sync.py --arch x86_64 --image disk.img --report /tmp/sync
python3 -B tests/smp/cpu_sync.py --replay /tmp/sync
"""

import argparse
import json
from pathlib import Path
import re
import subprocess as sp
import sys
import time

sys.dont_write_bytecode = True
from run import (BASE, COUNTS, MACHINES, build, check, check_amd64_aps,  # noqa: E402
                 check_loongarch_aps, check_remote_calls, digest, launch, qemu_command)

SOURCE = Path(__file__).with_suffix(".c")
MODES = ("normal", "trace")


def inspect(log, arch, cpus, trace):
    lines = log.read_text(errors="replace").splitlines()
    if arch == "x86_64":
        check_amd64_aps(lines, cpus, log)
    if arch == "loongarch64":
        check_loongarch_aps(lines, cpus)
    check_remote_calls(lines, cpus, log)
    check(sum(s.startswith("root=") and s.endswith(f" cpus={cpus}") for s in lines) == 1,
          "wrong boot CPU count")
    check(not any(re.search("panic|GLENDA:FAIL|GLENDA:FATAL", s, re.I) for s in lines),
          "guest error")

    def unique(prefix):
        rows = [s for s in lines if s.startswith(prefix)]
        check(len(rows) == 1, f"missing or duplicate {prefix}")
        return rows[0]

    mask = re.fullmatch(r"sync ok CPUs ([0-9a-f]{8})", unique("sync ok"))
    check(mask and 0 < int(mask[1], 16) < 1 << cpus, "invalid CPU mask")
    status = unique("GLENDA:TRACE t=1 a=1003 ")
    check(re.fullmatch(r"GLENDA:TRACE t=1 a=1003 b=0x1 c=0x0 d=0x[0-9a-f]+", status),
          "failed exit")
    order = [f"GLENDA:DISPATCH_SET cpus={cpus} first=0 offline=256",
             "bounds ok", "tsync ok", mask[0], status,
             f"GLENDA:CPU_RETIRED count={cpus}", "GLENDA:FLUSH status=0",
             "GLENDA:ENVIRONMENT_REAPED"]
    check(all(lines.count(s) == 1 for s in order), "missing or duplicate marker")
    check(sorted(order, key=lines.index) == order, "incorrect marker order")
    work = [s for s in lines if s.startswith("GLENDA:CPU_WORK ")]
    check(len(work) == cpus, "CPU work count")
    calls = 0
    for cpu in range(cpus):
        row = unique(f"GLENDA:CPU_WORK cpu={cpu} ")
        m = re.fullmatch(r"GLENDA:CPU_WORK cpu=\d+ entries=(\d+) calls=(\d+) "
                         r"services=(\d+) dispatch=(\d+) timers=(\d+)", row)
        check(m and int(m[1]) >= int(m[2]), "bad work counters")
        calls += int(m[2])
    check((calls == 0) == trace, "unexpected local path")
    if trace:
        # Each of the two protections rejects two getcpu outputs and
        # one timespec at three offsets. Unmapping adds one per syscall.
        for nr, count in zip((309, 228) if arch == "x86_64" else (168, 113), (13, 7)):
            faults = sum(s.startswith(f"GLENDA:TRACE t=1 a={nr} ") and
                         s.endswith(" d=0xfffffffffffffff2") for s in lines)
            check(faults == count, f"incorrect EFAULT count for syscall {nr}")
    return dict(log=digest(log), mask=mask[1], calls=calls)


def report(path):
    meta = json.loads((path / "inputs.json").read_text())
    arch, cpus = meta["arch"], meta["cpus"]
    check(arch in MACHINES and cpus in COUNTS, "invalid topology")
    check(meta["source"] == digest(SOURCE) and meta["app"] == digest(path / "sync"),
          "source or executable changed")
    check({p.name for p in path.glob("*.log")} == {m + ".log" for m in MODES}, "log set")
    return dict(inputs=meta, results={
        m: inspect(path / (m + ".log"), arch, cpus, m == "trace") for m in MODES
    })


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=MACHINES, default="x86_64")
    parser.add_argument("--cpus", choices=COUNTS, type=int, default=4)
    parser.add_argument("--image", type=Path)
    parser.add_argument("--root", type=Path, default=BASE)
    parser.add_argument("--min-memory-gib", type=int, default=6)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--report", type=Path)
    mode.add_argument("--replay", type=Path)
    args = parser.parse_args()
    if args.replay:
        expected = json.loads((args.replay / "summary.json").read_text())
        check(report(args.replay) == expected, "summary differs")
        print("CPU synchronization replay passed")
        return
    if not args.image or not args.image.is_file():
        parser.error("--report requires --image")
    out = args.report
    out.mkdir(parents=True)
    base = args.root / args.arch
    root, app = base / "base.ext4", out / "sync"
    build(base / "probe-sysroot", app, args.arch, SOURCE)
    meta = dict(arch=args.arch, cpus=args.cpus, source=digest(SOURCE), root=digest(root),
                image=digest(args.image), app=digest(app),
                qemu=sp.check_output([*qemu_command(args.arch), "--version"],
                                     text=True).splitlines()[0])
    (out / "inputs.json").write_text(json.dumps(meta, indent=2) + "\n")
    for name in MODES:
        while args.min_memory_gib and int(re.search(
                r"MemAvailable:\s+(\d+)", Path("/proc/meminfo").read_text())[1]
        ) <= args.min_memory_gib << 20:
            time.sleep(5)
        log = out / (name + ".log")
        launch(args.image, root, app, args.cpus, log, args.arch,
               extra=("trace=syscalls",) if name == "trace" else ())
        print(name, inspect(log, args.arch, args.cpus, name == "trace"), flush=True)
    (out / "summary.json").write_text(json.dumps(report(out), indent=2) + "\n")


if __name__ == "__main__":
    main()
