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
from plic_runtime import (  # noqa: E402
    ARCH, BASE, build, check, devices, digest, firmware, kernel_args,
)

CASES = ("NORMAL", "DEPENDENT", "CANCEL")
PAYLOAD = b"journal-data\0"


def launch(args, out):
    data = dict(arch=args.arch, image=digest(args.image), disk=digest(args.root))
    for kind in CASES:
        while args.min_free and int(Path("/proc/meminfo").read_text().split(
                "MemAvailable:")[1].split()[0]) < args.min_free * 1024:
            time.sleep(5)
        here = out / kind
        here.mkdir()
        app = here / "probe"
        src = here / "probe.c"
        src.write_text(f"#define {kind}\n" + Path(__file__).with_suffix(".c").read_text())
        build(args.sysroot, app, args.arch, src)
        data[kind] = digest(app)
        with tempfile.TemporaryDirectory() as td:
            layer = Path(td) / "trial.ext4"
            shutil.copyfile(args.root, layer)
            sp.run(["debugfs", "-w", "-R", f"write {app.resolve()} /ioprobe", layer], check=True)
            check(sp.check_output(["debugfs", "-R", "cat /ioprobe", layer]) == app.read_bytes(),
                  "probe installation")
            cmd = firmware(args.arch, args.image.resolve(), Path(td), 4) + devices(args.arch, layer)
            cmd += kernel_args("init=/ioprobe glenda.log=audit glenda.blk.batch=8 glenda.blk.irq=1 "
                               "glenda.blk.runtime=async glenda.smp.batch=1 glenda.smp.depth=1",
                               verbose=True)
            with (here / "console.log").open("xb") as f:
                sp.run(cmd + ["-accel", "tcg"], stdin=sp.DEVNULL, stdout=f, stderr=sp.STDOUT,
                       timeout=150, check=True)
            with (here / "check.log").open("xb") as f:
                sp.run(["e2fsck", "-fn", layer], check=True, stdout=f, stderr=sp.STDOUT)
            payload = sp.check_output(["debugfs", "-R", "cat /journal-probe", layer])
            check(payload == PAYLOAD, "lost committed file")
            (here / "readback").write_bytes(payload)
    check(digest(args.image) == data["image"] and digest(args.root) == data["disk"], "source write")
    (out / "inputs.json").write_text(json.dumps(data, indent=2)+"\n")


def verify(lines, kind, arch):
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
    check(arch in (ARCH, "aarch64"), "architecture")
    label = "mpidr" if arch == "aarch64" else "hart"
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
    ids = [x[1] for x in phases]
    check([x[2] for x in phases] == (list(range(1, 6)) if kind == "NORMAL" else [1])
          and ids == sorted(set(ids)) == [x[1] for x in starts] == [x[1] for x in ends]
          and [x[-1] for x in ends] == ids[1:]+[0], "cursor chain")
    barriers = [x[0] for x in io if x[3] == 6]
    for i, (phase, begin, end) in enumerate(zip(phases, starts, ends)):
        check(phase[0] < begin[0] < barriers[i] < end[0] and begin[2] > 0
              and end[6] == int(kind == "CANCEL"), "premature resume")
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
    return dict(case=kind, tickets=n, barriers=6, phases=len(ids), peers=sum(x[4] for x in ends),
                overlap=sum(x[5] for x in ends), vectors=totals[3], zeroed=totals[5])


def replay(out):
    meta = json.loads((out / "inputs.json").read_text())
    results = []
    for kind in CASES:
        here = out / kind
        log, fsck = here / "console.log", here / "check.log"
        check(digest(here / "probe") == meta[kind] and b"Pass 5:" in fsck.read_bytes()
              and (here / "readback").read_bytes() == PAYLOAD, "offline verification")
        text = log.read_text(errors="replace")
        row = verify(text.splitlines(), kind, meta["arch"])
        bad = [("phase=1", "phase=0"), ("live=0", "live=1"), ("IO_RESUME", "DUPLICATE"),
               ("IO_PENDING", "MISSING"), ("barriers=6", "barriers=7"), ("TEST_JOURNAL_PEER", "EARLY")]
        for before, after in bad:
            try:
                verify(text.replace(before, after).splitlines(), kind, meta["arch"])
            except (RuntimeError, ValueError):
                continue
            raise RuntimeError("accepted " + after)
        results.append(dict(**row, mutations=len(bad), log=digest(log), fsck=digest(fsck)))
    return json.dumps(dict(inputs=meta, results=results), indent=2)+"\n"


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--arch", choices=(ARCH, "aarch64"), default=ARCH)
    p.add_argument("--image", type=Path)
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
