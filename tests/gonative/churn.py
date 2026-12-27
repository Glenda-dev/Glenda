#!/usr/bin/env python3
"""Validate detached Go M retirement using the kernel and application transcripts."""
import argparse
import json
from pathlib import Path
import re
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from smp import (PLATFORMS, check, devices, firmware, firmware_paths, kernel_args,  # noqa: E402
                 parse_cpus, qemu_command, sha)

SOURCE = Path(__file__).with_name("churn") / "main.go"
ROUNDS = 128
# Static Go profile. Slot reuse adds LIMIT to the logical ID. These are
# execution slots rather than hardware CPUs.
LIMIT = 64
STACK = 16384
ARENA = 0x6000000
LAYOUT = r"tid=(\d+) stack=(0x[0-9a-f]+) size=(\d+) rx=(0x[0-9a-f]+)"


def values(line, pattern):
    m = re.fullmatch(pattern, line)
    check(m, "malformed record: " + line)
    data = tuple(int(v, 0) for v in m.groups())
    check(all(0 <= i < 1 << 64 for i in data), "counter outside u64")
    return data


def inspect(text, arch, n, *, legacy=False):
    """The legacy path measures ordering only. It never certifies REAPED."""
    lines = text.splitlines()
    check(arch in PLATFORMS and type(n) is int and 1 <= n <= 64, "invalid guest profile")
    check(not any(re.search(r"GLENDA:(FAIL|FAULT|EXCEPTION|STOP_FAILED)|native fault|panic:|fatal error:", s)
                  for s in lines), "guest failed")

    def one(prefix, pattern):
        found = [(i, s) for i, s in enumerate(lines) if s.startswith(prefix)]
        check(len(found) == 1, "expected exactly one " + prefix)
        i, line = found[0]
        return (i, *values(line[len(prefix):], pattern))

    root, = one("root=", rf"0x[0-9a-f]+ direct_bytes=\d+ cpus={n}")
    start, = one("GLENDA:NATIVE machine=", rf"{PLATFORMS[arch][0]} GNA1=[1-9]\d* B2=0x[0-9a-f]+ entry=0x[0-9a-f]+ interpreter=false")
    done, first, last = one("GO_CHURN ", rf"count={ROUNDS} first=(\d+) last=(\d+) unique={ROUNDS}")
    process, = one("GLENDA:PROCESS exit ", r"pid=1 status=0 wait=0")
    final, requests = one("GLENDA:NATIVE EXIT ", r"status=0 requests=([1-9]\d*)")
    check(root < start < done < process < final, "invalid process lifetime")
    prepared, stacks, windows = {}, {}, {}
    started, reaped, exited = set(), set(), set()
    lifetime = {}
    ids = []
    reuse = proven = peak = 0
    for index, line in enumerate(lines):
        if line.startswith("GO_CHURN_IDS"):
            check(not legacy and start < index < done and len(exited) == ROUNDS, "premature application IDs")
            row = values(line, r"GO_CHURN_IDS offset=(\d+)" + r" (\d+)" * 16)
            check(row[0] == len(ids) and len(ids) < ROUNDS, "missing or duplicate ID group")
            ids.extend(row[1:])
            continue
        if line.startswith("GO_CHURN"):
            check(index == done, "unknown application record")
        if not line.startswith("GLENDA:THREAD"):
            continue
        check(start < index < process, "thread outside process lifetime")
        if line.startswith("GLENDA:THREAD prepared "):
            tid, base, size, rx = values(line, "GLENDA:THREAD prepared " + LAYOUT)
            slot = 1 + (tid - 1) % LIMIT
            check(1 < tid <= 0x3fff_fffe and slot > 1 and tid not in prepared, "invalid logical ID")
            check(rx == 0x80000 + (slot - 2) * 12 * 4096, "incorrect RX binding")
            previous = windows.get(rx)
            if previous is None:
                check(tid == len(windows) + 2, "skipped initial slot")
            else:
                check(tid == previous + LIMIT and previous in exited, "live or skipped RX generation")
            check(size == STACK and base % 16 == 0 and ARENA <= base < base + size <= ARENA + (64 << 20),
                  "invalid g0 stack")
            check(all(old == base or abs(old - base) >= size for old in stacks), "partially overlapping stack")
            prepared[tid] = (base, size, rx)
            windows[rx] = tid
            if base in stacks:
                old = stacks[base]
                check(old in exited, "stack reused before thread exit")
                reuse += 1
                # An observed successor in the same slot implies that the
                # provider allowed that slot to be reused by this point.
                proven += int(old + LIMIT in prepared)
            stacks[base] = tid
            peak = max(peak, len(prepared) - len(exited))
        elif line.startswith("GLENDA:THREAD started "):
            tid, = values(line, r"GLENDA:THREAD started tid=(\d+)")
            check(tid in prepared and tid not in started, "unprepared or duplicate start")
            started.add(tid)
            lifetime[tid] = [index]
        elif line.startswith("GLENDA:THREAD reaped "):
            tid, *data = values(line, "GLENDA:THREAD reaped " + LAYOUT)
            check(not legacy and tid in started and tid not in reaped and prepared[tid] == tuple(data),
                  "duplicate or mismatched retirement")
            reaped.add(tid)
            lifetime[tid].append(index)
        else:
            tid, = values(line, r"GLENDA:THREAD exit tid=(\d+) status=0")
            check(tid in started and tid not in exited and (legacy or tid in reaped),
                  "unconfirmed or duplicate exit")
            exited.add(tid)

    check(set(prepared) == started and len(exited) == ROUNDS and first != last and
          {first, last} <= exited, "incomplete thread lifetime")
    if not legacy:
        check(len(ids) == ROUNDS and set(ids) == exited == reaped and (first, last) == (ids[0], ids[-1]),
              "application and kernel disagree")
        # Channel deliveries are ordered but exit may lag the delivery.
        # Each delivery must fit between start and terminal publication.
        earliest = 0
        for tid in ids:
            begin, end = lifetime[tid]
            earliest = max(earliest, begin)
            check(earliest < end, "impossible application thread order")
    check(reuse > 0 and len(windows) < len(prepared), "no reuse")
    cpu, gates = {}, {}
    for i, line in enumerate(lines):
        if line.startswith("GLENDA:NATIVE_CPU "):
            c, calls = values(line, r"GLENDA:NATIVE_CPU cpu=(\d+) calls=(\d+) timers=\d+ idle=\d+ ipi=\d+")
            check(process < i < final and c not in cpu, "duplicate or misplaced CPU")
            cpu[c] = calls
        elif line.startswith("GLENDA:NATIVE_GATE "):
            c, count = values(line, r"GLENDA:NATIVE_GATE cpu=(\d+) entries=\d+ wait=\d+ hold=\d+ max_wait=\d+ max_hold=\d+ batches=\d+ requests=(\d+) peak=\d+")
            check(process < i < final and c not in gates, "duplicate or misplaced gate")
            gates[c] = count
    if n > 1:
        online, = one("online=", rf"{n} boot_hwid=\d+")
        check(start < online < done and set(cpu) == set(gates) == set(range(n))
              and sum(bool(v) for v in cpu.values()) >= 2 and sum(gates.values()) == requests, "inconsistent SMP accounting")
    else:
        check(not cpu and not gates, "unexpected AP evidence")
    return dict(arch=arch, cpus=n, requests=requests, calls=[cpu[i] for i in sorted(cpu)],
                prepared=len(prepared), peak=peak, exits=len(exited), reaped=len(reaped),
                stacks=len(stacks), stack_reuse=reuse, rx_windows=len(windows),
                rx_reuse=len(prepared)-len(windows), successor_before_reuse=proven,
                first=first, last=last, certified=not legacy)


def audit(path, legacy=False):
    m = re.fullmatch(r"([a-z0-9_]+)-([1-9]\d*)-(?:boot|\d+)\.log", path.name)
    check(m, "expected ARCH-N-boot.log or ARCH-N-ROUND.log")
    return dict(name=path.name, sha256=sha(path),
                **inspect(path.read_text(errors="replace"), m[1], int(m[2]), legacy=legacy))


def schedule(meta):
    check(type(meta["rounds"]) is int and 1 <= meta["rounds"] <= 20, "invalid rounds")
    for key, choices in (("arches", PLATFORMS), ("cpus", range(1, 65))):
        data = meta[key]
        check(data and len(set(data)) == len(data) and all(i in choices for i in data), "bad " + key)
    for r in range(meta["rounds"]):
        for arch in meta["arches"]:
            for n in meta["cpus"]:
                yield arch, n, f"{arch}-{n}-{r}.log"


def replay(out):
    meta = json.loads((out / "inputs.json").read_text())
    check(meta["source"] == sha(SOURCE) and re.fullmatch(r"[0-9a-f]{64}", meta["image"]), "changed probe")
    runs = [audit(out / name) for _, _, name in schedule(meta)]
    check(len(runs) == len(list(out.glob("*.log"))), "unexpected logs")
    return json.dumps(dict(inputs=meta, runs=runs), indent=2) + "\n"


def capture(args):
    out, image = args.report, args.image.resolve()
    out.mkdir(parents=True)
    meta = dict(source=sha(SOURCE), image=sha(image), cpus=args.cpus, arches=args.arch, rounds=args.rounds,
                firmware={a: [sha(p) for p in firmware_paths(a)] for a in args.arch},
                qemu={a: sp.check_output(qemu_command(a)+["--version"], text=True).splitlines()[0]
                      for a in args.arch})
    (out / "inputs.json").write_text(json.dumps(meta, indent=2) + "\n")
    with tempfile.TemporaryDirectory() as tmp:
        for arch, n, name in schedule(meta):
            while int(re.search(r"MemAvailable:\s+(\d+)", Path("/proc/meminfo").read_text())[1]) <= (
                    args.min_memory_gib << 20):
                time.sleep(5)
            cmd = firmware(arch, image, Path(tmp), n) + devices(arch, None)
            cmd += kernel_args("glenda.native.clock=gate")
            with (out / name).open("xb") as log:
                sp.run(cmd, stdin=sp.DEVNULL, stdout=log, stderr=sp.STDOUT, timeout=120, check=True)
            print(name, audit(out / name)["stack_reuse"], flush=True)
    check(sha(image) == meta["image"], "changed image")
    (out / "summary.json").write_text(replay(out))


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--arch", nargs="+", choices=PLATFORMS, default=list(PLATFORMS))
    p.add_argument("--cpus", nargs="+", type=parse_cpus, default=[1, 2, 4, 8])
    p.add_argument("--rounds", type=int, choices=range(1, 21), default=1)
    p.add_argument("--min-memory-gib", type=int, default=6)
    p.add_argument("--image", type=Path)
    g = p.add_mutually_exclusive_group(required=True)
    g.add_argument("--report", type=Path)
    g.add_argument("--replay", type=Path)
    g.add_argument("--inspect", type=Path, nargs="+")
    g.add_argument("--legacy-audit", type=Path, nargs="+")
    opts = p.parse_args()
    if opts.replay:
        summary = replay(opts.replay)
        check(summary == (opts.replay / "summary.json").read_text(), "modified evidence")
        print(summary, end="")
    elif opts.report:
        if not opts.image:
            p.error("--report requires a churn --image")
        capture(opts)
    else:
        for path in opts.inspect or opts.legacy_audit:
            print(json.dumps(audit(path, legacy=bool(opts.legacy_audit))))
