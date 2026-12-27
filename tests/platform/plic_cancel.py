#!/usr/bin/env python3
"""Join the authenticated clean flush on exit_group before slot retirement."""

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


def launch(args, out):
    app = out / "probe"
    build(args.sysroot, app, args.arch, Path(__file__).with_suffix(".c"))
    data = dict(arch=args.arch, image=digest(args.image), disk=digest(args.root), probe=digest(app))
    (out / "inputs.json").write_text(json.dumps(data, indent=2) + "\n")
    while args.min_free and int(Path("/proc/meminfo").read_text().split(
            "MemAvailable:")[1].split()[0]) < args.min_free * 1024:
        time.sleep(5)
    with tempfile.TemporaryDirectory() as td:
        root = Path(td) / "cancel.ext4"
        shutil.copyfile(args.root, root)
        sp.run(["debugfs", "-w", "-R", f"write {app.resolve()} /ioprobe", root], check=True)
        check(sp.check_output(["debugfs", "-R", "cat /ioprobe", root]) == app.read_bytes(),
              "probe installation")
        cmd = firmware(args.arch, args.image.resolve(), Path(td), 4) + devices(args.arch, root)
        cmd += kernel_args("init=/ioprobe glenda.log=audit glenda.blk.batch=8 glenda.blk.irq=1 "
                           "glenda.blk.runtime=async glenda.smp.batch=1 glenda.smp.depth=1",
                           verbose=True)
        with (out / "console.log").open("xb") as f:
            sp.run(cmd + ["-accel", "tcg"], stdin=sp.DEVNULL, stdout=f, stderr=sp.STDOUT,
                   timeout=150, check=True)
        with (out / "check.log").open("xb") as f:
            sp.run(["e2fsck", "-fn", root], check=True, stdout=f, stderr=sp.STDOUT)
    check(data["image"] == digest(args.image) and data["disk"] == digest(args.root), "source write")


def verify(lines):
    def rows(prefix, pattern):
        res = []
        for i, line in enumerate(lines):
            if line.startswith(prefix):
                m = re.fullmatch(prefix + pattern, line)
                check(m, f"bad {prefix}")
                res.append((i, *map(int, m.groups())))
        return res

    start, = rows("GLENDA:IO_PENDING ", r"id=(\d+) slot=(\d+) tid=(\d+) generation=(\d+)")
    end, = rows("GLENDA:IO_RESUME ", r"id=(\d+) slot=(\d+) tid=(\d+) turns=(\d+) leases=(\d+) peers=(\d+) overlap=(\d+) cancel=1 status=0")
    first, last = rows("GLENDA:IO_RECEIPT ", r"ticket=(\d+) cpu=(\d+) op=6 offset=0 bytes=0 vectors=(\d+) waits=(\d+)")
    loan, final = rows("GLENDA:IO_OWNER ", r"ticket=(\d+) origin=(\d+) executor=(\d+) target=(\d+)")
    drain, = rows("GLENDA:IO_DRAIN ", "reservations=1 withdrawn=0 completed=1 local=0 live=0")
    stats, = rows("GLENDA:IO_RETIRED ", r"tickets=2 reads=0 writes=0 flushes=2 vectors=(\d+) waits=(\d+) failed=0 zeroed=(\d+)")
    flush, unmount = rows("GLENDA:FLUSH ", "status=0")
    check(start[1:4] == end[1:4] == (1, 2, 2) and start[4] > 0, "wrong cancellation")
    check(first[1] == 1 and last[1:3] == (2, 0) and loan[1:3] == (1, 1)
          and loan[4] == first[2] and 0 <= loan[3] < 4 and loan[3] != loan[4]
          and 0 <= loan[4] < 4 and final[1:] == (2, 256, 0, 0), "wrong worker")
    check(first[3] and last[3] and stats[1] == first[3]+last[3] and stats[2] == first[4]+last[4]
          and stats[3] and not stats[3] % 4096, "IRQ accounting")
    check(start[0] < lines.index("TEST_IO_EXIT_GROUP") < loan[0] < first[0] < flush[0] < end[0]
          < drain[0] < lines.index("GLENDA:CPU_RETIRED count=4") < final[0] < last[0]
          < unmount[0] < stats[0] < lines.index("GLENDA:ENVIRONMENT_REAPED"), "wrong order")
    check(not any(x.startswith(("GLENDA:FAIL", "GLENDA:BLOCK_ERROR", "GLENDA:IO_ERROR",
                               "GLENDA:STOP_FAILED")) for x in lines), "guest failure")
    return dict(slot=start[2], tid=start[3], generation=start[4], executor=loan[3],
                target=loan[4], leases=end[5], vectors=stats[1], zeroed=stats[3])


def replay(out):
    inputs = json.loads((out / "inputs.json").read_text())
    log, fs = out / "console.log", out / "check.log"
    check(digest(out / "probe") == inputs["probe"] and b"Pass 5:" in fs.read_bytes(), "probe or fsck")
    text = log.read_text(errors="replace")
    arch = inputs.get("arch", ARCH)
    check(arch in (ARCH, "aarch64"), "wrong test architecture")
    label = "mpidr" if arch == "aarch64" else "hart"
    cpus = re.findall(rf"^GLENDA:IO_CPU cpu=(\d+) {label}=(\d+) serviced=\d+$", text, re.M)
    check([int(c) for c, _ in cpus] == list(range(4)) and
          sorted(int(hw) for _, hw in cpus) == list(range(4)), "CPU identity")
    row = verify(text.splitlines())
    bad = [("cancel=1", "cancel=0"), ("ticket=2 cpu=", "ticket=1 cpu="),
           ("IO_RESUME id=1", "IO_RESUME id=2"), ("completed=1 local=0 live=0", "completed=1 local=0 live=1"),
           ("IO_PENDING id=1 slot=2", "IO_PENDING id=1 slot=1")]
    for a, b in bad:
        try:
            verify(text.replace(a, b).splitlines())
        except (RuntimeError, ValueError):
            continue
        raise RuntimeError("accepted " + b)
    return json.dumps(dict(inputs=inputs, log=digest(log), fsck=digest(fs),
                           rejected=len(bad), result=row), indent=2)+"\n"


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
