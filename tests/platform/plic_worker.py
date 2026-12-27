#!/usr/bin/env python3
"""RV64, ARM64, AMD64 and LoongArch64 TCG storage lending, concurrent policy helpers and CPU retirement."""

import argparse
from collections import Counter
import json
from pathlib import Path
import re
import shutil
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from plic_runtime import (  # noqa: E402
    BASE, ARCH, build, check, devices, digest, firmware, kernel_args, parse,
)

CASES = (
    ("single", 1, "worker", False, None),
    ("rotation", 4, "worker", False, None),
    ("help-local", 4, "local", True, None),
    ("help-worker", 4, "worker", True, None),
    ("offline", 4, "worker", True, 0),
)


ASYNC_CASES = (
    ("clean", 4, "async", True, None),
    ("dirty", 4, "async", False, None),
    ("single-clean", 1, "async", True, None),
    ("worker-recheck", 4, "worker", True, None),
)


def matrix(arch, asynchronous):
    if asynchronous:
        return ASYNC_CASES
    if arch == "loongarch64":
        return (*CASES, ("forward", 8, "worker", True, None))
    return CASES


def launch(args, out):
    meta = dict(arch=args.arch, image=digest(args.image), disk=digest(args.root), size=args.root.stat().st_size)
    if args.async_flush:
        meta["async_flush"] = True
        meta["continuations"] = 2
    for source in ("plic_runtime", "plic_worker"):
        app = out / source
        build(args.sysroot, app, args.arch, Path(__file__).with_name(source + ".c"))
        meta[source] = digest(app)
    (out / "inputs.json").write_text(json.dumps(meta, indent=2)+"\n")
    for name, count, mode, concurrent, omit in matrix(args.arch, args.async_flush):
        while args.min_free and int(Path("/proc/meminfo").read_text().split(
                "MemAvailable:")[1].split()[0]) < args.min_free * 1024:
            time.sleep(5)
        with tempfile.TemporaryDirectory() as td:
            layer = Path(td) / "layer.ext4"
            shutil.copyfile(args.root, layer)
            app = out / ("plic_worker" if concurrent else "plic_runtime")
            sp.run(["debugfs", "-w", "-R", f"write {app.resolve()} /ioprobe", layer], check=True)
            check(sp.check_output(["debugfs", "-R", "cat /ioprobe", layer]) == app.read_bytes(),
                  "probe installation")
            options = "init=/ioprobe glenda.log=audit glenda.blk.batch=8"
            if args.arch not in ("x86_64", "loongarch64"):
                options += " glenda.blk.irq=1"
            # Use the same helper load in both worker comparisons. A
            # budget of one isolates lease handovers in the async cases.
            options += f" glenda.blk.runtime={mode} glenda.smp.batch={1 if mode == 'async' else 16}"
            if omit is not None:
                options += f" glenda.cpu.offline={omit}"
            with (out / (name + ".log")).open("xb") as f:
                cmd = firmware(args.arch, args.image.resolve(), Path(td), count)
                if args.arch == "loongarch64":
                    cmd[cmd.index("-m") + 1] = "1536"
                cmd += devices(args.arch, layer) + kernel_args(options, verbose=True)
                if args.arch != "x86_64":
                    cmd += ["-accel", "tcg"]
                sp.run(cmd, stdin=sp.DEVNULL, stdout=f,
                       stderr=sp.STDOUT, timeout=150, check=True)
            if not concurrent:
                data = sp.check_output(["debugfs", "-R", "cat /io-proof", layer])
                (out / (name + ".bin")).write_bytes(data)
            with (out / (name + ".fsck")).open("xb") as f:
                sp.run(["e2fsck", "-fn", layer], check=True, stdout=f, stderr=sp.STDOUT)
            print(name, flush=True)
    check(digest(args.root) == meta["disk"] and digest(args.image) == meta["image"], "changed source")


def verify(out, size, name, count, mode, concurrent, omit, *, arch=ARCH, staged=False):
    log = out / (name + ".log")
    fsck = out / (name + ".fsck")
    lines = log.read_text(errors="replace").splitlines()
    on = set(range(count)) - {omit}
    mark = lines.index(f"GLENDA:CPU_RETIRED count={len(on)}")
    check(b"Pass 5:" in fsck.read_bytes() and lines.index("GLENDA:ENVIRONMENT_REAPED") > mark,
          "unclean shutdown")
    check(not any(s.startswith(("GLENDA:FAIL", "GLENDA:IO_ERROR", "GLENDA:STOP_FAILED",
                                "GLENDA:BLOCK_ERROR", "GLENDA:IO_FALLBACK")) for s in lines),
          "runtime failure or fallback")

    def records(prefix, pattern):
        rows = []
        for i, line in enumerate(lines):
            if line.startswith(prefix):
                m = re.fullmatch(prefix + pattern, line)
                check(m, f"{name} malformed {prefix}")
                rows.append((i, *map(int, m.groups())))
        return rows

    owner = records("GLENDA:IO_OWNER ", r"ticket=(\d+) origin=(\d+) executor=(\d+) target=(\d+)")
    events = records("GLENDA:IO_RECEIPT ", r"ticket=(\d+) cpu=(\d+) op=(\d+) offset=(\d+) bytes=(\d+) vectors=(\d+) waits=(\d+)")
    totals, = records("GLENDA:IO_RETIRED ", r"tickets=(\d+) reads=(\d+) writes=(\d+) flushes=(\d+) vectors=(\d+) waits=(\d+) failed=0 zeroed=(\d+)")
    drain = records("GLENDA:IO_DRAIN ", r"reservations=(\d+) withdrawn=(\d+) completed=(\d+) local=(\d+) live=0")
    ident = {"aarch64": "mpidr", "x86_64": "apic", "loongarch64": "cpuid"}.get(arch, "hart")
    cpus = records("GLENDA:IO_CPU ", rf"cpu=(\d+) {ident}=(\d+) serviced=(\d+)")
    end, n, reads, writes, flushes, vectors, waits, pages = totals
    check(len(owner) == len(events) == n == reads+writes+flushes and pages > 0 and pages % 4096 == 0
          and sum(r[6] for r in events) == vectors and sum(r[7] for r in events) == waits,
          "incomplete queue retirement")
    if arch == "x86_64":
        lanes = records("GLENDA:MSIX_LANE ", r"cpu=(\d+) apic=(\d+) bdf=0x20 vector=226 private=(\d+)")
        check([r[1:3] for r in lanes] == [(i, i) for i in range(count)]
              and all(r[3] and r[3] % 4096 == 0 for r in lanes)
              and sum(r[3] for r in lanes) == pages and waits >= vectors == n,
              "wrong block MSI-X authority or retirement")
    if arch == "loongarch64":
        lanes = records("GLENDA:EXTIOI_LANE ",
                        r"cpu=(\d+) cpuid=(\d+) bdf=0x20 vector=(\d+) cascade=(\d+) private=(\d+)")
        forward = records("GLENDA:EXTIOI_FORWARD ", r"cpu=(\d+) cpuid=(\d+)")
        check([r[1:3] for r in lanes] == [(i, i) for i in range(min(count, 4))]
              and [r[1:] for r in forward] == [(i, i) for i in range(4, count)]
              and len({r[3] for r in lanes}) == len(lanes)
              and all(r[5] and r[5] % 4096 == 0 and 2 <= r[4] <= 5 for r in lanes)
              and all(r[4] < 4 for r in owner)
              and sum(r[5] for r in lanes) == pages and waits >= vectors == n,
              "wrong EXTIOI authority or retirement")
        if name == "forward":
            check(any(r[3] >= 4 and r[4] < 4 for r in owner), "missing forwarded loan")
    served, helped = Counter(), Counter()
    remote = distinct = 0
    active = 48 if concurrent else n-2
    prev = 0
    for i, ((a, ticket, origin, executor, target), event) in enumerate(zip(owner, events), 1):
        b, seq, cpu, op, offset, length, irq, _ = event
        check(prev < a < b < end and ticket == seq == i and target == cpu and irq > 0, "stale receipt")
        prev = b
        served[target] += 1
        if i <= active:
            check({origin, executor, target} <= on and b < mark, "work on absent CPU")
            if origin != executor:
                helped[executor] += 1
            remote += executor != target
            distinct += len({origin, executor, target}) == 3
        else:
            check(a > mark and origin == 256 and executor == target == 0, "late worker")
        if concurrent:
            check(op == 6 and not (offset or length), "unexpected concurrent transfer")
    check([r[1] for r in cpus] == list(range(count)) and sorted(r[2] for r in cpus) == list(range(count))
          and [r[3] for r in cpus] == [served[i] for i in range(count)], "wrong executor counters")
    if mode in ("worker", "async"):
        (at, issued, withdrawn, completed, local), = drain
        check(events[active-1][0] < at < mark and issued == completed+withdrawn and local+issued == active
              and remote == completed, "worker accounting")
        if count == 1:
            check(not issued and local == active, "single CPU must make progress")
        elif not concurrent:
            check(completed > 0 and len(served) > 1, "missing peer servicing")
    else:
        check(not drain and not remote, "local route borrowed")
    row = dict(case=name, log=digest(log), fsck=digest(fsck), tickets=n, vectors=vectors,
               policy_help=sum(helped.values()), worker=remote, distinct=distinct, cpu=dict(served))
    if concurrent:
        check(n == flushes == 49 and lines.count("GLENDA:FLUSH status=0") == 49 and
              lines.index("TEST_IO_CONCURRENT") < mark, "incomplete sync workload")
        counters = records("GLENDA:CPU_COMPLETIONS ",
                           r"cpu=(\d+) turns=\d+ drained=\d+ remote=(\d+) .*")
        check((count == 1 or sum(helped.values()) > 0) and {r[1] for r in counters} == on and
              all(helped[cpu] <= total for _, cpu, total in counters), "no remote policy help")
    else:
        row["data"] = parse(out, name, count, mode, size, arch, preload_cpu=0)["data"]
    pending = records("GLENDA:IO_PENDING ", r"id=(\d+) slot=(\d+) tid=(\d+) generation=(\d+)")
    resume = records("GLENDA:IO_RESUME ", r"id=(\d+) slot=(\d+) tid=(\d+) turns=(\d+) leases=(\d+) peers=(\d+) overlap=(\d+) cancel=0 status=(\d+)")
    stored = records("GLENDA:IO_STORED ", r"id=(\d+) slot=(\d+) tid=(\d+) generation=(\d+)")
    stages = records("GLENDA:IO_JOURNAL ", r"id=(\d+) phase=(\d+)")
    check((staged and name == "dirty") or not stages, "unexpected journal")
    check((staged and name == "clean") or not stored, "unexpected stored receipt")
    if name == "clean":
        check(pending and len(pending) == len(resume) <= completed, "missing completion")
        # Collection of a finished device operation and delivery of
        # its result may occur on different turns and in different orders.
        complete = {r[1]: r for r in resume}
        parked = {r[1]: r for r in stored}
        check(len(complete) == len(resume) and len(parked) == len(stored)
              and parked.keys() <= complete.keys(), "duplicate or unknown ticket")
        previous = last = 0
        delivered = {}
        for p in pending:
            check(p[1] in complete, "lost syscall result")
            r = complete[p[1]]
            check(previous < p[0] < r[0] < mark and p[1:4] == r[1:4] and p[4] > 0
                  and last < p[1] <= issued and r[6] >= r[7] and r[-1] == 0
                  and delivered.get(p[2], 0) < p[0], "continuation ownership")
            delivered[p[2]] = r[0]
            if p[1] in parked:
                saved = parked[p[1]]
                check(p[1:] == saved[1:] and p[0] < saved[0] < r[0], "stale stored result")
                previous = saved[0]
            else:
                previous = r[0]
            last = p[1]
        if staged:
            check(len(pending) == completed and not withdrawn, "detached worker not conserved")
            row.update(stored=len(stored))
        check(any(r[4] and r[5] and r[6] for r in resume), "no peer progress across policy leases")
        row.update(continuations=len(resume), peers=sum(r[6] for r in resume),
                   worker_overlap=sum(r[7] for r in resume))
    elif staged and name == "dirty":
        check(len(pending) == len(resume) == len(stages) == 10 and
              [s[2] for s in stages] == list(range(1, 6)) * 2, "missing journal stage")
        flush = [e for e in events if e[3] == 6]
        for i, (stage, p, r) in enumerate(zip(stages, pending, resume)):
            following = 0 if i % 5 == 4 else pending[i+1][1]
            check(stage[1] == p[1] == r[1] and stage[0] < p[0] < flush[i][0] < r[0] < mark
                  and p[2:4] == r[2:4] == (1, 1) and p[4] and r[-1] == following,
                  "broken journal cursor")
        row.update(continuations=len(pending))
    else:
        check(not pending and not resume, "unexpected continuation")
    return row


def replay(out):
    meta = json.loads((out / "inputs.json").read_text())
    for app in ("plic_runtime", "plic_worker"):
        check(digest(out / app) == meta[app], "probe changed")
    arch = meta.get("arch", ARCH)
    cases = matrix(arch, meta.get("async_flush"))
    check(arch in (ARCH, "aarch64", "x86_64", "loongarch64"), "unexpected ISA")
    check(meta.get("continuations", 1) in (1, 2), "invalid journal format")
    rows = [verify(out, meta["size"], *case, arch=arch, staged=meta.get("continuations") == 2)
            for case in cases]
    check(sum(row["distinct"] for row in rows), "no three-way service transfer")
    return json.dumps(dict(inputs=meta, results=rows), indent=2)+"\n"


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--arch", choices=(ARCH, "aarch64", "x86_64", "loongarch64"), default=ARCH)
    p.add_argument("--image", type=Path)
    p.add_argument("--async-flush", action="store_true")
    p.add_argument("--root", type=Path)
    p.add_argument("--sysroot", type=Path)
    p.add_argument("--min-free", type=int, default=0, help="minimum available host RAM in MiB")
    mode = p.add_mutually_exclusive_group(required=True)
    mode.add_argument("--report", type=Path)
    mode.add_argument("--replay", type=Path)
    args = p.parse_args()
    if args.replay:
        actual = replay(args.replay)
        check(actual == (args.replay / "summary.json").read_text(), "changed evidence")
        print(actual, end="")
    elif args.image:
        args.root = args.root or BASE / args.arch / "base.ext4"
        args.sysroot = args.sysroot or BASE / args.arch / "probe-sysroot"
        args.report.mkdir(parents=True)
        launch(args, args.report)
        (args.report / "summary.json").write_text(replay(args.report))
    else:
        p.error("--image required")


if __name__ == "__main__":
    main()
