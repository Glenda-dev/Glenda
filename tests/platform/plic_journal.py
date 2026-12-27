#!/usr/bin/env python3
"""Exercise the mounted JBD2 cursor with independent progress, dependent reads and exit_group."""

import argparse
import json
from pathlib import Path
import re
import shutil
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from runtime_platform import LABEL, command, controller  # noqa: E402
from plic_runtime import (  # noqa: E402
    ARCH, BASE, build, check, devices, digest,
)

CASES = ("NORMAL", "DEPENDENT", "CANCEL")
PAYLOAD = b"journal-data\0"


def root_devices(arch, disk, write_iops):
    dev = devices(arch, disk)
    if write_iops is not None:
        check(type(write_iops) is int and 0 < write_iops < 1 << 63, "invalid write rate")
        drive, = [i for i, option in enumerate(dev) if i and dev[i-1] == "-drive" and ",id=root," in option]
        dev[drive] += f",iops_wr={write_iops}"
    return dev


def launch(args, out):
    data = dict(arch=args.arch, image=digest(args.image), disk=digest(args.root))
    if args.commit and args.commit != "off":
        data["commit_write"] = "all" if args.commit == "all" else True
    if args.writeback:
        data["writeback"] = True
    if args.trace:
        data["trace"] = True
    if args.load:
        data["load_rounds"] = 1 << 25
    if args.refill:
        data["refill"] = True
    if args.write_iops is not None:
        data["normal_write_iops"] = args.write_iops
    for kind in CASES:
        trace = args.trace and kind == "NORMAL"
        while args.min_free and int(Path("/proc/meminfo").read_text().split(
                "MemAvailable:")[1].split()[0]) < args.min_free * 1024:
            time.sleep(5)
        here = out / kind
        here.mkdir()
        app = here / "probe"
        src = here / "probe.c"
        extra = "#define MEASURE_WRITE\n" if trace else ""
        if trace and args.load:
            extra += "#define FIXED_WORK\n"
        src.write_text(extra + f"#define {kind}\n" + Path(__file__).with_suffix(".c").read_text())
        build(args.sysroot, app, args.arch, src)
        data[kind] = digest(app)
        with tempfile.TemporaryDirectory() as td:
            layer = Path(td) / "trial.ext4"
            shutil.copyfile(args.root, layer)
            sp.run(["debugfs", "-w", "-R", f"write {app.resolve()} /ioprobe", layer], check=True)
            check(sp.check_output(["debugfs", "-R", "cat /ioprobe", layer]) == app.read_bytes(),
                  "probe installation")
            dev = root_devices(args.arch, layer, args.write_iops if trace else None)
            cmd = command(args.arch, args.image, Path(td), dev, commit=args.commit, trace=trace, refill=args.refill, writeback=args.writeback)
            with (here / "console.log").open("xb") as f:
                sp.run(cmd, stdin=sp.DEVNULL, stdout=f, stderr=sp.STDOUT,
                       timeout=150, check=True)
            for line in (here / "console.log").read_text(errors="replace").splitlines():
                check(not line.startswith(("GLENDA:FAIL", "GLENDA:FAULT", "GLENDA:STOP_FAILED")),
                      f"{kind} guest failed: {line}")
            with (here / "check.log").open("xb") as f:
                sp.run(["e2fsck", "-fn", layer], check=True, stdout=f, stderr=sp.STDOUT)
            payload = sp.check_output(["debugfs", "-R", "cat /journal-probe", layer])
            check(payload == PAYLOAD, "lost committed file")
            (here / "readback").write_bytes(payload)
    check(digest(args.image) == data["image"] and digest(args.root) == data["disk"], "source write")
    (out / "inputs.json").write_text(json.dumps(data, indent=2)+"\n")


def write_phases(enabled, kind):
    if not enabled or kind != "NORMAL":
        return []
    return [2, 3, 5] if enabled == "all" else [3]


def intersection(start, end, worker, issuer, users):
    """Guest ticks shared with an independent user interval, unioned once."""
    total, cursor = 0, start
    for _, cpu, tid, begin, finish in sorted(users, key=lambda r: r[3]):
        if cpu == worker or tid == issuer:
            continue
        left, right = max(cursor, begin), min(end, finish)
        if right > left:
            total += right - left
            cursor = right
    return total


def timing(records, transfers, retired, reaped, load=False):
    timing, = records("IO_TIMING", r"hz=(\d+) users=(\d+) writes=(\d+)")
    root, = records("ROOT_READ", r"bytes=\d+ ticks=\d+ hz=(\d+) chains=\d+ kicks=\d+ batch=\d+")
    windows = records("IO_WINDOW", r"ticket=(\d+) offset=(\d+) start=(\d+) end=(\d+)")
    users = records("IO_USER", r"cpu=(\d+) tid=(\d+) start=(\d+) end=(\d+)")
    at, hz, count, writes = timing
    check(retired < at < reaped and root[1] == hz > 0 and len(users) == count > 0
          and len(windows) == writes == len(transfers) > 0
          and all(at < r[0] < reaped for r in users + windows), "missing timing samples")
    last = {}
    for _, cpu, tid, start, end in users:
        check(cpu < 4 and tid > 0 and 0 < start <= end < 2**64 and last.get(cpu, 0) <= start,
              "invalid user interval")
        last[cpu] = end
    if load:
        # The probe creates exactly one compute thread, pinned to CPU 3.
        # Exclude setup before migration and the parent's service turns.
        users = [r for r in users if r[1:3] == (3, 3)]
        check(users, "unobserved compute thread")
    else:
        check(any(cpu == 2 and tid == 1 for _, cpu, tid, _, _ in users), "unobserved peer")
    rows, previous = [], 0
    for (_, ticket, offset, start, end), (phase, receipt) in zip(windows, transfers):
        worker = receipt[2]
        check(previous <= start and 0 < start <= end < 2**64 and ticket == receipt[1]
              and offset == receipt[4], "unmatched write interval")
        previous = end
        overlap = intersection(start, end, worker, 2, users)
        rows.append(dict(phase=phase, ticket=ticket, cpu=worker, ticks=end-start, shared_ticks=overlap))
    shared = sum(r["shared_ticks"] for r in rows)
    return dict(hz=hz, users=count, windows=rows, shared_ns=shared * 10**9 // hz,
                total_ns=sum(r["ticks"] for r in rows) * 10**9 // hz)


def verify(lines, kind, arch, enabled=False, trace=False, load=False, refill=False, writeback=False):
    def records(prefix, pattern):
        result = []
        for i, line in enumerate(lines):
            if line.startswith("GLENDA:" + prefix + " "):
                m = re.fullmatch("GLENDA:" + prefix + " " + pattern, line)
                check(m, f"invalid {prefix}")
                result.append((i, *map(int, m.groups())))
        return result

    phases = records("IO_JOURNAL", r"id=(\d+) phase=(\d+)")
    starts = records("IO_PENDING", r"id=(\d+) slot=2 tid=2 generation=(\d+)")
    ends = records("IO_RESUME", r"id=(\d+) slot=2 tid=2 turns=(\d+) leases=(\d+) peers=(\d+) overlap=(\d+) cancel=(\d+) status=(\d+)")
    gates = records("IO_GATE", r"id=(\d+) phase=(\d+) op=(\d+)")
    io = records("IO_RECEIPT", r"ticket=(\d+) cpu=(\d+) op=(\d+) offset=(\d+) bytes=(\d+) vectors=(\d+) waits=(\d+)")
    totals, = records("IO_RETIRED", r"tickets=(\d+) reads=1 writes=(\d+) flushes=6 vectors=(\d+) waits=(\d+) failed=0 zeroed=(\d+)")
    drain, = records("IO_DRAIN", r"reservations=(\d+) withdrawn=(\d+) completed=(\d+) local=(\d+) live=0")
    commit, = records("COMMIT", r"seq=(\d+) blocks=(\d+)")
    sync, = records("SYNC_STATS", r"count=2 barriers=6 total_ns=\d+ read_ns=\d+ write_ns=\d+ flush_ns=\d+")
    label = controller(lines, arch)
    cpus = records("IO_CPU", rf"cpu=(\d+) {label}=(\d+) serviced=(\d+)")
    check([r[1] for r in cpus] == list(range(4)) and sorted(r[2] for r in cpus) == list(range(4))
          and all(sum(x[2] == r[1] for x in io) == r[3] for r in cpus), "CPU totals")
    n = len(io)
    check(n == totals[1] == totals[2]+7 == drain[1]+drain[4]+2 and drain[1] == drain[2]+drain[3]
          and all(r[1] == i and r[6] for i, r in enumerate(io, 1))
          and totals[3:5] == (sum(r[6] for r in io), sum(r[7] for r in io))
          and totals[5] > 0 and totals[5] % 4096 == 0, "ticket accounting")
    check([r[3] for r in io] == [4, 5, 5, 6, 5, 6, 5, 6] + [5]*(n-13) + [6, 5, 6, 5, 6],
          "journal groups")
    js = io[4][4]
    check(io[0][4:6] == io[1][4:6] == io[-2][4:6] == (0, 4096)
          and js > 0 and io[4][4:6] == io[-4][4:6] == (js, 4096)
          and io[2][4:6] == (js+4096, (commit[2]+2)*4096)
          and io[6][4:6] == (js+io[2][5], 4096)
          and sum(x[5] for x in io[8:-5]) == commit[2]*4096
          and io[7][0] < commit[0] < io[8][0], "premature publication")
    writes = records("IO_COMMIT_WRITE", r"id=(\d+) phase=([235]) offset=(\d+)")
    barriers = [x[0] for x in io if x[3] == 6]
    chain = phases.copy()
    receipts = barriers.copy()
    check([x[2] for x in phases] == (list(range(1, 6)) if kind == "NORMAL" else [1]),
          "journal phase order")
    expected = write_phases(enabled, kind)
    check([w[2] for w in writes] == expected, "background write order")
    owners = records("IO_OWNER", r"ticket=(\d+) origin=(\d+) executor=(\d+) target=(\d+)")
    transfers = []
    homes = records("IO_WRITEBACK", r"id=(\d+) offset=(\d+) bytes=(\d+)")
    ranges = io[8:-5] if writeback and kind == "NORMAL" else []
    check(len(homes) == len(ranges), "missing checkpoint ranges")
    previous = 0
    for j, ((at, ident, off, size), device) in enumerate(zip(homes, ranges)):
        check((off, size) == device[4:6] and 0 < size <= 4 << 20 and (off | size) % 4096 == 0
              and (off == 0 if j == 0 else off >= previous and (off > previous or ranges[j-1][5] == 4 << 20))
              and (off + size <= js or off >= js + 4096 * 4096) and commit[0] < at,
              "wrong checkpoint extent")
        previous = off + size
        writes.append((at, ident, 4, off))
    writes.sort()
    home_index = 0
    for i, write in enumerate(writes):
        phase = write[2]
        index = phase - 1 + i
        following = phases[phase-1][0]
        if phase == 4:
            transfer = ranges[home_index]
            home_index += 1
            if home_index < len(homes):
                following = homes[home_index][0]
        else:
            transfer = {2: io[4], 3: io[6], 5: io[-4]}[phase]
        transfers.append((phase, transfer))
        owner, = [r for r in owners if r[1] == transfer[1]]
        check(barriers[phase-2] < write[0] < starts[index][0] < ends[index-1][0]
              < owner[0] < transfer[0] < following < starts[index+1][0]
              < ends[index][0] < barriers[phase-1]
              and write[3] == transfer[4] and owner[3] != owner[4] == transfer[2] and ends[index][2],
              "journal page ownership")
        chain.insert(index, write)
        receipts.insert(index, transfer[0])
    ids = [x[1] for x in chain]
    check(ids == sorted(set(ids)) == [x[1] for x in starts] == [x[1] for x in ends]
          and [x[-1] for x in ends] == ids[1:]+[0], "cursor chain")
    for i, (phase, begin, end) in enumerate(zip(chain, starts, ends)):
        check(phase[0] < begin[0] < receipts[i] < end[0] and begin[2] == starts[0][2] > 0
              and end[6] == int(kind == "CANCEL"), "premature resume")
    if load:
        marker = "TEST_JOURNAL_COMPUTE rounds=33554432 result=d7ca722300d25841"
        check(lines.count(marker) == 1 and ends[-1][0] < lines.index(marker) < lines.index("TEST_JOURNAL_OK")
              and "TEST_JOURNAL_PEER" not in lines, "wrong fixed workload")
    else:
        peer = lines.index("TEST_JOURNAL_PEER")
        check(starts[0][0] < peer < barriers[0] and ends[0][2] and ends[0][3] and ends[0][4],
              "no independent service")
    if kind == "DEPENDENT":
        gate, = gates
        check(gate[1:3] == (ids[0], 1) and peer < gate[0] < barriers[0], "missing volume gate")
    else:
        check(not gates, "unexpected dependent operation")
    if kind != "CANCEL":
        check(ends[-1][0] < lines.index("TEST_JOURNAL_OK") < drain[0], "lost syscall")
    check(barriers[4] < ends[-1][0] < drain[0] < lines.index("GLENDA:CPU_RETIRED count=4")
          < io[-2][0] < barriers[-1] < sync[0] < totals[0] < lines.index("GLENDA:ENVIRONMENT_REAPED")
          and not any(x.startswith(("GLENDA:FAIL", "GLENDA:BLOCK_ERROR", "GLENDA:IO_ERROR",
                                    "GLENDA:STOP_FAILED", "GLENDA:IO_CANCEL_ERROR")) for x in lines),
          "teardown")
    row = dict(case=kind, tickets=n, barriers=6, phases=len(phases), peers=sum(x[4] for x in ends),
                overlap=sum(x[5] for x in ends), vectors=totals[3], zeroed=totals[5])

    if writeback:
        row["writeback"] = dict(ranges=len(homes), bytes=sum(h[3] for h in homes))
    if refill:
        permit, = records("CPU_REFILL", r"limit=(\d+) attempts=(\d+) accepted=(\d+) peak=(\d+)")
        _, limit, attempts, accepted, peak = permit
        check(limit > 1 and accepted <= attempts and peak <= limit and
              (not load or accepted > 0 and peak > 1), "missing supplemental permits")
        row["refill"] = dict(limit=limit, attempts=attempts, accepted=accepted, peak=peak)
    if trace:
        row["timing"] = timing(records, transfers, totals[0], lines.index("GLENDA:ENVIRONMENT_REAPED"), load)
    else:
        check(not any(s.startswith(("GLENDA:IO_TIMING", "GLENDA:IO_WINDOW", "GLENDA:IO_USER"))
                      for s in lines), "unexpected timing data")
    return row


def replay(out):
    meta = json.loads((out / "inputs.json").read_text())
    enabled = meta.get("commit_write", False)
    check(type(enabled) is bool or enabled == "all", "invalid commit option")
    writeback = meta.get("writeback", False)
    check(type(writeback) is bool, "invalid writeback selection")
    trace = meta.get("trace", False)
    check(type(trace) is bool and (not trace or enabled or writeback), "invalid trace selection")
    load = "load_rounds" in meta
    check(not load or trace and type(meta["load_rounds"]) is int and meta["load_rounds"] == 1 << 25,
          "wrong load profile")
    if "normal_write_iops" in meta:
        rate = meta["normal_write_iops"]
        check(load and type(rate) is int and 0 < rate < 1 << 63, "invalid recorded write rate")
    refill = meta.get("refill", False)
    check(type(refill) is bool and (not refill or enabled == "all"), "invalid supplemental selection")
    results = []
    for kind in CASES:
        here = out / kind
        log, fsck = here / "console.log", here / "check.log"
        check(digest(here / "probe") == meta[kind] and b"Pass 5:" in fsck.read_bytes()
              and (here / "readback").read_bytes() == PAYLOAD, "offline verification")
        text = log.read_text(errors="replace")
        row = verify(text.splitlines(), kind, meta["arch"], enabled, trace and kind == "NORMAL", load and kind == "NORMAL", refill, writeback)
        bad = [("phase=1", "phase=0"), ("live=0", "live=1"), ("IO_RESUME", "DUPLICATE"),
               ("IO_PENDING", "MISSING"), ("barriers=6", "barriers=7"), ("TEST_JOURNAL_PEER", "EARLY")]
        if load and kind == "NORMAL":
            bad[-1] = ("result=d7ca722300d25841", "result=0")
        if enabled:
            row["commit_writes"] = len(write_phases(enabled, kind))
            if kind == "NORMAL":
                bad.extend([("IO_COMMIT_WRITE", "MISSING_WRITE"),
                            ("phase=3 offset=", "phase=3 offset=9")])
                if enabled == "all":
                    bad.extend([("phase=2 offset=", "phase=2 offset=9"),
                                ("phase=5 offset=", "phase=5 offset=9"),
                                ("phase=2 offset=", "phase=5 offset=")])
        if writeback and kind == "NORMAL":
            first = next(line for line in text.splitlines() if line.startswith("GLENDA:IO_WRITEBACK "))
            bad.extend([(first, ""), (first, first+"\n"+first), (first, first.replace("offset=0", "offset=4096")),
                        (first, first.replace("bytes=", "bytes=9"))])
        if trace and kind == "NORMAL":
            bad.extend([("IO_WINDOW", "MISSING_WINDOW"), ("IO_USER", "MISSING_USER"),
                        ("IO_TIMING hz=", "IO_TIMING hz=9")])
        if refill:
            bad.append(("CPU_REFILL", "MISSING_REFILL"))
        for before, after in bad:
            try:
                verify(text.replace(before, after).splitlines(), kind, meta["arch"], enabled, trace and kind == "NORMAL", load and kind == "NORMAL", refill, writeback)
            except (RuntimeError, ValueError, IndexError):
                continue
            raise RuntimeError("accepted " + after)
        results.append(dict(**row, mutations=len(bad), log=digest(log), fsck=digest(fsck)))
    return json.dumps(dict(inputs=meta, results=results), indent=2)+"\n"


class Once(argparse.Action):
    """Every journal option has at most one source, including identical repeats."""
    def __call__(self, parser, namespace, values, option_string=None):
        if getattr(namespace, self.dest) is not None:
            raise argparse.ArgumentError(self, "specified more than once")
        setattr(namespace, self.dest, self.const if self.nargs == 0 else values)


def main():
    p = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    p.add_argument("--arch", action=Once, choices=tuple(LABEL))
    p.add_argument("--writeback", action=Once, nargs=0, const=True, help="detach ordinary home ranges after durable commit")
    p.add_argument("--refill", action=Once, nargs=0, const=True, help="allow supplemental user grants during --commit all")
    p.add_argument("--write-iops", action=Once, type=int, help="limit NORMAL root writes per second for a separate --load run")
    p.add_argument("--load", action=Once, nargs=0, const=True, help="measure a third thread doing fixed user work")
    p.add_argument("--trace", action=Once, nargs=0, const=True, help="measure guest-time overlap for NORMAL")
    p.add_argument("--commit", action=Once, nargs="?", const="commit", choices=("off", "commit", "all"),
                   help="detach JBD2 commit only (default when specified), or publish, commit and retire")
    p.add_argument("--image", action=Once, type=Path)
    p.add_argument("--root", action=Once, type=Path)
    p.add_argument("--sysroot", action=Once, type=Path)
    p.add_argument("--min-free", action=Once, type=int, help="minimum available host RAM in MiB")
    mode = p.add_mutually_exclusive_group(required=True)
    mode.add_argument("--report", action=Once, type=Path)
    mode.add_argument("--replay", action=Once, type=Path)
    args = p.parse_args()
    if args.replay:
        actual = replay(args.replay)
        inputs = json.loads(actual)["inputs"]
        if args.arch is not None:
            check(inputs["arch"] == args.arch, "wrong replay architecture")
        if args.writeback:
            check(inputs.get("writeback") is True, "missing writeback")
        if args.refill:
            check(inputs.get("refill") is True, "missing supplemental selection")
        if args.write_iops is not None:
            check(inputs.get("normal_write_iops") == args.write_iops, "wrong write rate")
        if args.load:
            check("load_rounds" in inputs, "missing compute load")
        if args.trace:
            check(inputs.get("trace") is True, "missing timing")
        if args.commit:
            observed = inputs.get("commit_write", False)
            check(observed == {"off": False, "commit": True, "all": "all"}[args.commit],
                  "wrong journal write selection")
        check(actual == (args.replay / "summary.json").read_text(), "changed evidence")
        print(actual, end="")
    elif args.image:
        args.arch = args.arch or ARCH
        args.min_free = args.min_free or 0
        if args.refill and args.commit != "all":
            p.error("--refill requires --commit all")
        if args.write_iops is not None and (not args.load or not 0 < args.write_iops < 1 << 63):
            p.error("--write-iops requires --load and a positive write rate")
        if args.load and not args.trace:
            p.error("--load requires --trace")
        if args.trace and not args.writeback and args.commit not in ("commit", "all"):
            p.error("--trace requires --commit or --writeback")
        args.root = args.root or BASE / args.arch / "base.ext4"
        args.sysroot = args.sysroot or BASE / args.arch / "probe-sysroot"
        args.report.mkdir(parents=True)
        launch(args, args.report)
        (args.report / "summary.json").write_text(replay(args.report))
    else:
        p.error("--image required")


if __name__ == "__main__":
    main()
