#!/usr/bin/env python3
"""Refuse unsupported FLUSH or a real writeback EIO without replaying I/O."""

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

FAULT = """[inject-error]
event = "flush_to_os"
errno = "5"
once = "on"
immediately = "on"
iotype = "flush"
"""


def launch(args, out):
    data = dict(arch=args.arch, image=digest(args.image), disk=digest(args.root))
    config = out / "inject.conf"
    config.write_text(FAULT)
    for kind in ("unsupported", "writeback"):
        while args.min_free and int(Path("/proc/meminfo").read_text().split(
                "MemAvailable:")[1].split()[0]) < args.min_free * 1024:
            time.sleep(5)
        app = out / kind
        src = out / (kind + ".c")
        dirty = kind == "writeback"
        src.write_text(("#define DIRTY\n" if dirty else "") + Path(__file__).with_suffix(".c").read_text())
        build(args.sysroot, app, args.arch, src)
        data[kind] = digest(app)
        with tempfile.TemporaryDirectory() as td:
            layer = Path(td) / "trial.ext4"
            shutil.copyfile(args.root, layer)
            sp.run(["debugfs", "-w", "-R", f"write {app.resolve()} /ioprobe", layer], check=True)
            check(sp.check_output(["debugfs", "-R", "cat /ioprobe", layer]) == app.read_bytes(),
                  "probe installation")
            dev = devices(args.arch, layer)
            if dirty:
                dev[dev.index("-drive")+1] = f"if=none,format=raw,id=root,file=blkdebug:{config.resolve()}:{layer}"
            else:
                pos, = [i for i, v in enumerate(dev) if ",drive=root," in v]
                dev[pos] += ",config-wce=off,write-cache=off"
            cmd = firmware(args.arch, args.image.resolve(), Path(td), 4) + dev
            cmd += kernel_args("init=/ioprobe glenda.log=audit glenda.blk.batch=8 glenda.blk.irq=1 "
                               "glenda.blk.runtime=async glenda.smp.batch=1", verbose=True)
            with (out / (kind + ".log")).open("xb") as f:
                sp.run(cmd + ["-accel", "tcg"], stdin=sp.DEVNULL, stdout=f, stderr=sp.STDOUT,
                       timeout=150, check=True)
            # No journal commit may survive this first failed barrier. Run
            # offline recovery only on our private disposable image.
            data[kind+"_crash"] = digest(layer)
            with (out / (kind + ".fsck")).open("xb") as f:
                result = sp.run(["e2fsck", "-fy", layer], stdout=f, stderr=sp.STDOUT)
                check(result.returncode in (0, 1), "recovery failed")
                sp.run(["e2fsck", "-fn", layer], check=True, stdout=f, stderr=sp.STDOUT)
            stat = sp.run(["debugfs", "-R", "stat /transient", layer], check=True,
                          capture_output=True)
            check(b"File not found" in stat.stderr, "premature commit")
            (out / (kind + ".stat")).write_bytes(stat.stderr)
    check(digest(args.image) == data["image"] and digest(args.root) == data["disk"], "source write")
    (out / "inputs.json").write_text(json.dumps(data, indent=2)+"\n")


def verify(lines, dirty, arch):

    def rows(prefix, pattern):
        res = []
        for i, line in enumerate(lines):
            if line.startswith(prefix):
                m = re.fullmatch(prefix + pattern, line)
                check(m, f"bad {prefix}")
                res.append((i, *map(int, m.groups())))
        return res

    errno = 5 if dirty else 95
    marker = "TEST_IO_EIO" if dirty else "TEST_IO_UNSUPPORTED"
    before = rows("GLENDA:IO_RECEIPT ", r"ticket=(\d+) cpu=\d+ op=(\d+) offset=\d+ bytes=\d+ vectors=(\d+) waits=(\d+)")
    check([r[2] for r in before] == ([4, 5, 5] if dirty else []), "unexpected I/O")
    owners = rows("GLENDA:IO_OWNER ", r"ticket=(\d+) origin=\d+ executor=\d+ target=\d+")
    rejected, = rows("GLENDA:IO_REJECTED ", rf"ticket=(\d+) cpu=\d+ op=6 offset=0 status=-{errno} vectors=(\d+) waits=(\d+)")
    end, = rows("GLENDA:IO_RETIRED ", r"tickets=(\d+) reads=(\d+) writes=(\d+) flushes=0 vectors=(\d+) waits=(\d+) failed=1 zeroed=(\d+)")
    drain, = rows("GLENDA:IO_DRAIN ", r"reservations=(\d+) withdrawn=(\d+) completed=(\d+) local=(\d+) live=0")
    check(arch in (ARCH, "aarch64"), "wrong architecture")
    label = "mpidr" if arch == "aarch64" else "hart"
    cpus = rows("GLENDA:IO_CPU ", rf"cpu=(\d+) {label}=(\d+) serviced=(\d+)")
    check([c[1] for c in cpus] == list(range(4)) and
          sorted(c[2] for c in cpus) == list(range(4)) and
          sum(c[3] for c in cpus) == len(before), "CPU accounting")
    check([r[1] for r in before] == list(range(1, len(before)+1)), "receipt order")
    n = len(before)+1
    check(rejected[1] == n == end[1] == drain[1]+drain[4] and drain[1] == drain[2]+drain[3]
          and [r[1] for r in owners] == list(range(1, n+1)), "retried I/O")
    check(end[2:4] == ((1, 2) if dirty else (0, 0)) and bool(rejected[2]) == dirty and
          end[4] == sum(r[3] for r in before)+rejected[2] and end[5] == sum(r[4] for r in before)+rejected[3]
          and end[6] and end[6] % 4096 == 0, "false IRQ or retirement counters")
    check(rejected[0] < lines.index(f"GLENDA:FLUSH status=-{errno}") < lines.index(marker)
          < drain[0] < lines.index("GLENDA:CPU_RETIRED count=4") < end[0]
          < lines.index("GLENDA:FAIL final checkpoint"), "error ownership")
    check(not any(s.startswith(("GLENDA:COMMIT", "GLENDA:FLUSH status=0", "GLENDA:STOP_FAILED",
              "GLENDA:MEMORY_RETURNED", "GLENDA:ENVIRONMENT_REAPED")) for s in lines), "false success")
    check(not dirty or "GLENDA:BLOCK_ERROR op=6 offset=0 bytes=0 status=-5" in lines, "encoded length")
    return dict(errno=errno, tickets=n, rejected_vectors=rejected[2], zeroed=end[6])


def replay(out):
    meta = json.loads((out / "inputs.json").read_text())
    check((out / "inject.conf").read_text() == FAULT, "injection changed")
    rows = []
    for name in ("unsupported", "writeback"):
        stat, fsck = out / (name+".stat"), out / (name+".fsck")
        check(digest(out / name) == meta[name] and b"File not found" in stat.read_bytes()
              and b"Pass 5:" in fsck.read_bytes(), "failed offline recovery")
        log = out / (name+".log")
        text = log.read_text(errors="replace")
        dirty = name == "writeback"
        arch = meta.get("arch", ARCH)
        row = verify(text.splitlines(), dirty, arch)
        bad = [("failed=1", "failed=0"), ("live=0", "live=1"),
               ("IO_REJECTED", "IO_RECEIPT"), ("zeroed=", "zeroed=1 "),
               ("FAIL final checkpoint", "MEMORY_RETURNED"),
               ("IO_OWNER ticket=1", "IO_OWNER ticket=2"),
               ("status=-5 vectors=" if dirty else "status=-95 vectors=", "status=0 vectors=0")]
        for old, new in bad:
            check(old in text, "missing mutation source")
            try:
                verify(text.replace(old, new).splitlines(), dirty, arch)
            except (RuntimeError, ValueError):
                continue
            raise RuntimeError("accepted " + new)
        row.update(log=digest(log), mutations=len(bad))
        rows.append(dict(**row, fsck=digest(fsck), stat=digest(stat)))
    return json.dumps(dict(inputs=meta, results=rows), indent=2)+"\n"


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
