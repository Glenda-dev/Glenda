#!/usr/bin/env python3
"""Force evacuation with both a running and a queued Linux permit."""
import argparse
import json
from pathlib import Path
import re
import sys
import tempfile

sys.dont_write_bytecode = True
from run import BASE, MACHINES, build, check, digest, launch  # noqa: E402
from cycle import control  # noqa: E402
from receipts import drain  # noqa: E402

SOURCE = Path(__file__).with_suffix(".c")


def parse(log, target, *, events=True, race=None):
    lines = log.read_text(errors="replace").splitlines()

    def one(prefix, pattern):
        hits = [s for s in lines if s.startswith(prefix)]
        check(len(hits) == 1, "expected one " + prefix)
        m = re.fullmatch(prefix + pattern, hits[0])
        check(m, "invalid " + prefix)
        return lines.index(hits[0]), *map(int, m.groups())

    if race is None:
        occupancy, outcome = "running=1 queued=1", "skipped=1 interrupted=1"
    else:
        occupancy, outcome = race
    begin, = one("GLENDA:DRAIN_BEGIN ", rf"cpu={target} issued=2 {occupancy}")
    end, full = one("GLENDA:DRAIN_END ",
                    rf"cpu={target} returned=2 {outcome} full=([12])")
    off, old = one("GLENDA:CYCLE_CLOSE ", rf"cpu={target} entries=(\d+) remaining=1")
    on, timer = one("GLENDA:CYCLE_OPEN ", rf"cpu={target} turns=128 timer_ticks=(\d+)")
    done, = one("SMP_CYCLE_LOAD ", "threads=6 steps=1152 futex=ok signal=ok tls=ok")
    exited, = one("GLENDA:TRACE t=1 a=1003 ", r"b=0x1 c=0x0 d=0x[0-9a-f]+")
    final, new, tick = one("GLENDA:CYCLE_END ", rf"cpu={target} entries=(\d+) turns=128 closing=0 timer_ticks=(\d+)")
    retired, = one("GLENDA:CPU_RETIRED ", "count=2")
    clean, = one("GLENDA:FLUSH ", "status=0")
    check(begin < end < off < on < done < exited < final < retired < clean, "cycle order")
    check(new > old > 0 and timer == tick > 0 and lines.count("GLENDA:ENVIRONMENT_REAPED") == 1,
          "missing post-cycle progress")
    if events:
        check(on < control(lines, target, False) < final, "control notification order")
    stats = drain(lines, {0, 1}, 2, 4)
    check(all(row["work_high"] == 2 for row in stats), "queues did not saturate")
    return dict(target=target, log=digest(log), full=full, before=old, after=new, queues=stats)


def replay(out):
    meta = json.loads((out / "inputs.json").read_text())
    check(meta["arch"] in MACHINES and meta["source"] == digest(SOURCE), "unexpected input")
    check(len(list(out.glob("*.log"))) == 2, "trial count")
    return dict(inputs=meta, results=[parse(out / f"pressure-{i}.log", i, events=meta.get("events", False)) for i in range(2)])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=MACHINES)
    parser.add_argument("--image", type=Path)
    parser.add_argument("--root", type=Path)
    parser.add_argument("--sysroot", type=Path)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--report", type=Path)
    mode.add_argument("--replay", type=Path)
    args = parser.parse_args()
    if args.replay:
        actual = json.dumps(replay(args.replay), indent=2) + "\n"
        check(actual == (args.replay / "summary.json").read_text(), "changed evidence")
        print(actual, end="")
        return
    if not (args.arch and args.image):
        parser.error("--arch and --image required")
    out = args.report
    out.mkdir(parents=True)
    root = args.root or BASE / args.arch / "base.ext4"
    sysroot = args.sysroot or BASE / args.arch / "probe-sysroot"
    meta = dict(arch=args.arch, events=True, image=digest(args.image), root=digest(root),
                source=digest(SOURCE), binaries=[])
    with tempfile.TemporaryDirectory() as td:
        for i in range(2):
            src, app = Path(td) / "task.c", Path(td) / "task"
            src.write_text(f"#define TARGET {i}\n" + SOURCE.read_text())
            build(sysroot, app, args.arch, src)
            meta["binaries"].append(digest(app))
            log = out / f"pressure-{i}.log"
            launch(args.image, root, app, 2, log, args.arch, extra=(
                f"glenda.cpu.cycle={i}", "glenda.cpu.cycle_pressure=1",
                "glenda.smp.depth=2", "glenda.smp.batch=4"))
            print(i, parse(log, i)["full"], flush=True)
    (out / "inputs.json").write_text(json.dumps(meta, indent=2) + "\n")
    (out / "summary.json").write_text(json.dumps(replay(out), indent=2) + "\n")


if __name__ == "__main__":
    main()
