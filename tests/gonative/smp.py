#!/usr/bin/env python3
"""Boot one four-slice root. Correlate Go workers and kernel user intervals."""
import argparse
from functools import cache
import hashlib
import json
from pathlib import Path
import re
import subprocess as sp
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
sys.dont_write_bytecode = True
sys.path.insert(0, str(ROOT / "tests/boot"))
from qemu_platform import (PLATFORMS, check, devices, firmware, firmware_paths,  # noqa: E402
                           kernel_args, parse_cpus, qemu_command)


def sha(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


@cache
def digest(slot):
    x = slot + 1
    for i in range(1 << 24):
        x = (1664525 * x + 1013904223 + i) & 0xffffffff
    return x


def inspect(text, arch, n, mode):
    lines = text.splitlines()
    check(arch in PLATFORMS and type(n) is int and 1 <= n <= 64
          and mode in ("gate", "local") and (n != 1 or mode == "gate"), "invalid boot selection")
    check(not any(s.startswith(("GLENDA:FAIL", "GLENDA:FAULT", "GLENDA:STOP_FAILED",
                                "fatal error:", "panic:")) or "native fault" in s for s in lines),
          "guest failed")

    def rows(prefix, pattern):
        found = []
        for s in lines:
            if s.startswith(prefix):
                match = re.fullmatch(pattern, s[len(prefix):])
                check(match, "invalid " + s)
                values = tuple(int(v, 0) for v in match.groups())
                check(all(0 <= v < 1 << 64 for v in values), "unsigned field overflow")
                found.append(values)
        return found

    def one(prefix, pattern):
        result = rows(prefix, pattern)
        check(len(result) == 1, "expected one " + prefix)
        return result[0]

    one("GLENDA:CPU_INFO ", rf"started=\d+ online=\d+ total={n}")
    one("GLENDA:NATIVE machine=", rf"{PLATFORMS[arch][0]} GNA1=\d+ B2=0x[0-9a-f]+ entry=0x[0-9a-f]+ interpreter=false")
    one("GO_CPU ", rf"ncpu={n} initial={n}")
    tids = one("GO_SMP ", r"p=2 first=(\d+) second=(\d+) work=8192 gc=4 timer=1")
    check(len(set(tids)) == 2 and min(tids) > 0, "Go workers shared a carrier")
    one("GLENDA:PROCESS exit ", r"pid=1 status=0 wait=0")
    requests, = one("GLENDA:NATIVE EXIT ", r"status=0 requests=([1-9]\d*)")
    steps = ["GLENDA:NATIVE machine=", "GO_CPU ", "GO_RUN slot=0 ", "GO_RUN slot=1 ",
             "GO_SMP ", "GLENDA:PROCESS exit ", "GLENDA:NATIVE EXIT "]
    check([p for s in lines for p in steps if s.startswith(p)] == steps, "wrong completion order")
    prepared = rows("GLENDA:THREAD prepared ",
                    r"tid=(\d+) stack=(0x[0-9a-f]+) size=(\d+) rx=(0x[0-9a-f]+)")
    windows, stacks, carriers = set(), [], {1}
    for tid, base, size, rx in prepared:
        check(tid > 1 and tid not in carriers and rx and rx % 4096 == 0 and rx not in windows,
              "duplicate thread or binding")
        check(base > 0 and base % 16 == 0 and size >= 2048 and base + size < 1 << 64
              and all(base + size <= a or b <= base for a, b in stacks), "overlapping g0 stacks")
        windows.add(rx)
        stacks.append((base, base + size))
        carriers.add(tid)
    started = [i for (i,) in rows("GLENDA:THREAD started ", r"tid=(\d+)")]
    check(len(set(started)) == len(started) and {1, *started} == carriers and set(tids) <= carriers,
          "unstarted native thread")
    for tid in started:
        check(next(i for i, s in enumerate(lines) if s.startswith(f"GLENDA:THREAD prepared tid={tid} "))
              < lines.index(f"GLENDA:THREAD started tid={tid}"), "start before prepare")
    runs = rows("GO_RUN ", r"slot=(\d+) tid=(\d+) ready=(\d+) gate=(\d+) begin=(\d+) end=(\d+) digest=(\d+)")
    check(len(runs) == 2 and runs[0][3] == runs[1][3], "invalid gate")
    for i, (slot, tid, ready, gate, begin, end, value) in enumerate(runs):
        check(slot == i and tid == tids[i] and 0 < ready <= gate <= begin < end and value == digest(i),
              "incorrect worker result")
    result = dict(cpus=n, clock=mode, carriers=len(carriers), workers=tids, requests=requests,
                  elapsed_ns=[r[5] - r[4] for r in runs])
    if n == 1:
        check(not any(s.startswith(("GLENDA:NATIVE_SMP ", "GLENDA:NATIVE_PAIR", "GLENDA:NATIVE_CPU ",
                                     "GLENDA:NATIVE_SPAN", "GLENDA:NATIVE_CLOCK ", "GLENDA:NATIVE_GATE "))
                      for s in lines), "single-CPU run claims parallelism")
        return result
    one("online=", rf"{n} boot_hwid=\d+")
    cpu = rows("GLENDA:NATIVE_CPU ", r"cpu=(\d+) calls=(\d+) timers=(\d+) idle=(\d+) ipi=(\d+)")
    gates = rows("GLENDA:NATIVE_GATE ",
                 r"cpu=(\d+) entries=(\d+) wait=(\d+) hold=(\d+) max_wait=(\d+) max_hold=(\d+) batches=(\d+) requests=(\d+) peak=(\d+)")
    for data in (cpu, gates):
        check(sorted(row[0] for row in data) == list(range(n)), "incomplete per-CPU evidence")
    check(sum(r[7] for r in gates) == requests and sum(bool(r[1]) for r in cpu) >= 2, "missing SMP work")
    result.update(service_wait=sum(r[2] for r in gates), hold=sum(r[3] for r in gates),
                  calls=[r[1] for r in sorted(cpu)])
    span = r"overlap=(\d+) a=(\d+),(\d+),(\d+),(\d+) b=(\d+),(\d+),(\d+),(\d+)"
    hz, *best = one("GLENDA:NATIVE_SMP ", r"hz=(\d+) " + span)
    check(hz, "zero frequency")

    def interval(overlap, ca, ta, a, b, cb, tb, c, d):
        check(max(ca, cb) < n and ca != cb and ta != tb and {ta, tb} <= carriers
              and min(b, d) - max(a, c) == overlap > 0, "invalid concurrent intervals")

    interval(*best)
    count, busy, full = one("GLENDA:NATIVE_PAIRS ", r"count=(\d+) busy=(\d+) full=(\d+)")
    pairs = rows("GLENDA:NATIVE_PAIR ", span + r" a_ns=(\d+),(\d+) b_ns=(\d+),(\d+)")
    check(count == len(pairs), "missing pair")
    # A later short call may replace the previous observation before
    # another CPU returns. Match both the online witnesses and retained
    # completed segments. Never infer overlap merely from elapsed time.
    valid = []
    observed, = one("GLENDA:NATIVE_SPANS ", r"count=(\d+)")
    spans = rows("GLENDA:NATIVE_SPAN ", r"cpu=(\d+) tid=(\d+) start=(\d+) end=(\d+) begin_ns=(\d+) end_ns=(\d+)")
    check(observed == len(spans) == len(set(spans)) and 0 < observed <= 16 * len(carriers),
          "missing or duplicate execution")
    for c, t, a, b, start, stop in spans:
        check(t in carriers and c < n and a < b and
              (start, stop) == (a * 1_000_000_000 // hz, b * 1_000_000_000 // hz),
              "wrong execution witness")
    # One logical thread cannot run twice, and one CPU cannot execute
    # two user intervals at once. The samples may arrive out of order.
    for field in (0, 1):
        previous = {}
        for row in sorted(spans, key=lambda s: s[2]):
            check(previous.get(row[field], 0) <= row[2], "conflicting execution witnesses")
            previous[row[field]] = row[3]
    first, second = ([s for s in spans if s[1] == tid] for tid in tids)

    def match(ca, cb, a, b, c, d):
        begin = max(a, c, runs[0][4], runs[1][4])
        end = min(b, d, runs[0][5], runs[1][5])
        if ca != cb and end > begin:
            valid.append((end - begin, ca, cb))

    for a in first:
        for b in second:
            match(a[0], b[0], *a[4:], *b[4:])
    seen = set()
    for pair in pairs:
        interval(*pair[:9])
        key = pair[2], pair[6]
        check(key[0] < key[1] and key not in seen, "duplicate or unsorted thread pair")
        seen.add(key)
        check(tuple(min(pair[j] * 1_000_000_000 // hz, (1 << 64) - 1) for j in (3, 4, 7, 8)) == pair[9:],
              "wrong 0407 conversion")
        if key == tuple(sorted(tids)):
            if key[0] == tids[0]:
                match(pair[1], pair[5], *pair[9:])
            else:
                match(pair[5], pair[1], *pair[11:], *pair[9:11])
    check(valid, "no kernel overlap during both worker computations")
    duration, ca, cb = max(valid)
    result.update(overlap_ns=duration, cpus_in_pair=[ca, cb], frequency=hz,
                  pairs=count, observed=observed, busy=busy, full=full)
    clocks = rows("GLENDA:NATIVE_CLOCK ", rf"cpu=(\d+) mode={mode} attempts=(\d+) local=(\d+) errors=(\d+) ticks=(\d+) gate=(\d+) wait=(\d+) hold=(\d+)")
    check(sorted(r[0] for r in clocks) == list(range(n)), "missing clock counters")
    for c, attempts, local, errors, ticks, gate, wait, hold in clocks:
        check(not errors and attempts == local + gate and (local or not ticks)
              and (gate or not (wait or hold)), "inconsistent clock cost")
    result["read_clock"] = dict(zip(("calls", "local", "errors", "ticks", "gate", "wait", "hold"),
                                    (sum(values) for values in list(zip(*clocks))[1:])))
    check(result["read_clock"]["calls"] > 0 and (result["read_clock"]["local"] > 0) == (mode == "local"),
          "clock placement not exercised")
    return result


def schedule(meta):
    arches, cpus = meta["arches"], meta["cpus"]
    modes = meta["clock"]
    for values, choices in ((arches, PLATFORMS), (cpus, range(1, 65)), (modes, ("gate", "local"))):
        check(type(values) is list and values and len(values) == len(set(values)) and all(v in choices for v in values),
              "unknown or duplicate setting")
    check(all(type(n) is int for n in cpus), "invalid CPU count")
    check(type(meta["rounds"]) is int and 1 <= meta["rounds"] <= 20, "invalid rounds")
    for r in range(meta["rounds"]):
        for arch in arches:
            for j, n in enumerate(cpus):
                order = modes if n > 1 else ["gate"]
                for mode in (order if (r + j) % 2 == 0 else order[::-1]):
                    yield arch, n, mode, f"{arch}-{n}-{mode}-{r}.log"


def replay(out):
    meta = json.loads((out / "inputs.json").read_text())
    check(meta["source"] == sha(Path(__file__).with_name("main.go")), "changed Go test")
    check(re.fullmatch("[a-f0-9]{64}", meta["image"]), "missing image digest")
    runs = []
    for arch, n, mode, name in schedule(meta):
        path = out / name
        data = inspect(path.read_text(errors="replace"), arch, n, mode)
        runs.append(dict(arch=arch, name=name, sha256=sha(path), **data))
    check(len(runs) == len(list(out.glob("*.log"))), "unexpected extra boots")
    return dict(inputs=meta, runs=runs)


def build(tmp, glenda):
    root = tmp / "root"
    config = root / "etc/glenda"
    config.mkdir(parents=True)
    (config / "runtime").write_bytes(b"go-smp-v1\n")
    (config / "services").write_bytes(b"unix-v1\n")
    for arch in PLATFORMS:
        sp.run([sys.executable, "-B", "tools/gonative/build.py", "--smp", arch,
                "./tests/gonative", root / arch / "init"], cwd=ROOT, check=True)
    image = tmp / "image"
    sp.run([glenda, "--offline", "--config", "x86_64-uefi-base", "image", "--release",
            "--rootfs", root, "--image-dir", image], cwd=ROOT, check=True)
    return image / "glenda.img"


def capture(args, tmp):
    out = args.report
    out.mkdir(parents=True)
    image = args.image.resolve() if args.image else build(tmp, args.glenda.resolve())
    meta = dict(image=sha(image), source=sha(Path(__file__).with_name("main.go")),
                cpus=args.cpus, arches=args.arch, clock=args.clock, rounds=args.rounds,
                firmware={a: [sha(p) for p in firmware_paths(a)] for a in args.arch},
                qemu={a: sp.check_output(qemu_command(a)+["--version"], text=True).splitlines()[0]
                      for a in args.arch})
    (out / "inputs.json").write_text(json.dumps(meta, indent=2)+"\n")
    failed = []
    for arch, n, mode, name in schedule(meta):
        while args.min_memory_gib and int(re.search(
                r"MemAvailable:\s+(\d+)", Path("/proc/meminfo").read_text())[1]
        ) <= args.min_memory_gib << 20:
            time.sleep(3)
        cmd = firmware(arch, image, tmp, n) + devices(arch, None)
        cmd += kernel_args("glenda.native.overlap=on glenda.native.clock=" + mode)
        path = out / name
        try:
            with path.open("xb") as f:
                sp.run(cmd, stdin=sp.DEVNULL, stdout=f, stderr=sp.STDOUT, check=True, timeout=120)
            row = inspect(path.read_text(errors="replace"), arch, n, mode)
            print(name, row.get("overlap_ns", "UP"), flush=True)
        except (RuntimeError, sp.SubprocessError) as error:
            print(name, error, file=sys.stderr, flush=True)
            failed.append(name)
    check(not failed, "failed boots: " + ", ".join(failed))
    check(sha(image) == meta["image"], "image changed during capture")
    (out / "summary.json").write_text(json.dumps(replay(out), indent=2) + "\n")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--arch", nargs="+", choices=PLATFORMS, default=list(PLATFORMS))
    p.add_argument("--cpus", nargs="+", type=parse_cpus, default=[1, 2, 4, 8])
    p.add_argument("--clock", nargs="+", choices=("gate", "local"), default=["gate", "local"])
    p.add_argument("--rounds", type=int, default=1)
    p.add_argument("--min-memory-gib", type=int, default=0)
    src = p.add_mutually_exclusive_group()
    src.add_argument("--image", type=Path)
    src.add_argument("--glenda", type=Path)
    g = p.add_mutually_exclusive_group(required=True)
    g.add_argument("--report", type=Path)
    g.add_argument("--replay", type=Path)
    opts = p.parse_args()
    if opts.replay:
        summary = json.dumps(replay(opts.replay), indent=2) + "\n"
        check(summary == (opts.replay / "summary.json").read_text(), "modified summary")
        print(summary, end="")
    else:
        if not (opts.glenda or opts.image):
            p.error("--report requires --glenda or --image")
        with tempfile.TemporaryDirectory() as tmpdir:
            capture(opts, Path(tmpdir))
