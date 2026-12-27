"""Verify clock-only idle and the bounded UART, alarm and descriptor paths."""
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
from receipts import drain, records  # noqa: E402
from run import (BASE, HERE, MACHINES, build, check, check_amd64_aps, check_loongarch_aps,  # noqa: E402
                 check_remote_calls, devices, digest, firmware, kernel_args, launch)

SOURCE = HERE / "deadline.c"


def events(image, root, app, log, arch):
    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        layer = tmp / "events.ext4"
        shutil.copyfile(root, layer)
        result = sp.check_output(["debugfs", "-w", "-R", f"write {app} /events", layer])
        check(b"Allocated inode:" in result, "failed to stage events")
        check(sp.check_output(["debugfs", "-R", "cat /events", layer]) == app.read_bytes(), "events readback")
        cmd = (firmware(arch, image, tmp, 4) + devices(arch, layer)
               + kernel_args("init=/events glenda.log=audit", verbose=True))
        if "-accel" not in cmd:
            cmd += ["-accel", "tcg"]
        check(cmd[cmd.index("-accel") + 1] == "tcg", "TCG required")
        stop = time.monotonic() + 120
        with log.open("xb") as out, sp.Popen(cmd, stdin=sp.PIPE, stdout=out, stderr=sp.STDOUT) as proc:
            try:
                while proc.poll() is None and time.monotonic() < stop:
                    if b"DEADLINE UART\n" in log.read_bytes().replace(b"\r", b""):
                        time.sleep(.05)
                        proc.stdin.write(b"\x03")
                        proc.stdin.flush()
                        break
                    time.sleep(.005)
                check(proc.wait(timeout=20) == 0, "events shutdown")
            finally:
                if proc.poll() is None:
                    proc.kill()
                    proc.wait()


def readings(lines, live):
    rows = [line.removeprefix("^C") for line in lines if "DEADLINE " in line]
    kinds = "SLAPUI" if live else "TTTT"
    check(len(rows) == len(kinds), "incomplete clock probe")
    values = []
    for kind, line in zip(kinds, rows):
        if kind == "U":
            check(line == "DEADLINE UART", "missing UART rendezvous")
            continue
        match = re.fullmatch(rf"DEADLINE {kind} ([1-9]\d*)", line)
        check(match and int(match[1]) < 1 << 64, "invalid clock row")
        value = int(match[1])
        minimum = {"T": 100, "S": 30, "L": 180, "A": 50, "P": 20, "I": 1}[kind]
        check(value >= minimum * 1_000_000, "early timer")
        if kind in "AI":
            check(value < (850 if kind == "A" else 950) * 1_000_000, "missed interruption")
        values.append(value)
    return values


def parse(path, arch, live):
    lines = path.read_text(errors="replace").splitlines()
    if arch == "x86_64":
        check_amd64_aps(lines, 4, path)
    if arch == "loongarch64":
        check_loongarch_aps(lines, 4)
    check_remote_calls(lines, 4, path)
    check(not any(re.search("panic|errno=|GLENDA:(FAIL|EXCEPTION|FATAL)", s, re.I)
                  for s in lines), "clock failure")
    exits = [s for s in lines if s.startswith("GLENDA:TRACE t=1 a=1003 ")]
    check(len(exits) == 1 and re.fullmatch(r"GLENDA:TRACE t=1 a=1003 b=0x1 c=0x0 d=0x[0-9a-f]+",
                                         exits[0]), "probe exit")
    order = ["GLENDA:DISPATCH_SET cpus=4 first=0 offline=256",
             "GLENDA:CPU_MODE local=1 depth=2", "GLENDA:CPU_SERVICE batch=4 values=1 poll_us=0",
             exits[0], "GLENDA:CPU_RETIRED count=4", "GLENDA:FLUSH status=0", "GLENDA:ENVIRONMENT_REAPED"]
    check(all(lines.count(s) == 1 for s in order) and sorted(order, key=lines.index) == order,
          "clock lifecycle")
    vals = readings(lines[lines.index(order[2]):lines.index(exits[0])], live)
    check(vals == readings(lines, live), "out-of-scope observations")
    online = set(range(4))
    completion = drain(lines, online, 2, 4)
    check(all(not item["discarded"] for item in completion), "incomplete clock work")
    time_rows = records(lines, "TIME", "user_ns system_ns idle_ns policy_wait_ns idle_ipi user_ipi", online)
    idle = [s for s in lines if s.startswith("GLENDA:IDLE")]
    check(len(idle) == 1 and re.fullmatch(r"GLENDA:IDLE waits=[1-9]\d*", idle[0]), "idle count")
    return dict(serial=digest(path), elapsed_ns=vals, waits=int(idle[0].split("=")[1]),
                totals={k: sum(v[k] for v in time_rows.values()) for k in time_rows[0]})


def summarize(folder, meta):
    result = {key: parse(folder / f"{key}.log", meta["arch"], key == "events")
              for key in ("quiet", "events")}
    check(result["quiet"]["waits"] == 4, "unexpected clock-only polling")
    check(result["events"]["waits"] > 4, "missing event rechecks")
    for label in ("before", "legacy"):
        if label in meta:
            baseline = parse(folder / f"{label}.log", meta["arch"], False)
            check(baseline["waits"] > 4 and baseline["serial"] != result["quiet"]["serial"],
                  "missing bounded polling in " + label)
            result[label] = baseline
    if "legacy" in meta:
        result["legacy_events"] = parse(folder / "legacy_events.log", meta["arch"], True)
    check(len({run["serial"] for run in result.values()}) == len(result), "duplicate evidence")
    return dict(inputs=meta, runs=result)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=MACHINES, default="x86_64")
    for name in ("before", "legacy", "image", "root", "sysroot", "report", "replay"):
        parser.add_argument("--" + name, type=Path)
    args = parser.parse_args()
    if args.replay:
        saved = json.loads((args.replay / "report.json").read_bytes())
        meta = saved["inputs"]
        check(meta["arch"] in MACHINES and meta["source"] == digest(SOURCE), "wrong clock source")
        for name in ("before", "legacy", "image", "root"):
            value = getattr(args, name)
            if value:
                check(meta.get(name) == digest(value), "changed " + name)
        check(saved == summarize(args.replay, meta), "changed evidence")
        return
    if not args.report or not args.image:
        parser.error("supply --image with --report, or --replay")
    root = args.root or BASE / args.arch / "base.ext4"
    sysroot = args.sysroot or BASE / args.arch / "probe-sysroot"
    args.report.mkdir(parents=True)
    with tempfile.TemporaryDirectory() as tmp:
        app = Path(tmp) / "deadline"
        build(sysroot, app, args.arch, SOURCE)
        meta = dict(arch=args.arch, source=digest(SOURCE), root=digest(root),
                    probe=digest(app), image=digest(args.image))
        if args.before:
            meta["before"] = digest(args.before)
            check(meta["before"] != meta["image"], "identical images")
            launch(args.before, root, app, 4, args.report / "before.log", args.arch, init="/deadline")
        if args.legacy:
            meta["legacy"] = digest(args.legacy)
            check(meta["legacy"] not in (meta["image"], meta.get("before")), "identical legacy image")
            launch(args.legacy, root, app, 4, args.report / "legacy.log", args.arch, init="/deadline")
            events(args.legacy, root, app, args.report / "legacy_events.log", args.arch)
        launch(args.image, root, app, 4, args.report / "quiet.log", args.arch, init="/deadline")
        events(args.image, root, app, args.report / "events.log", args.arch)
        check(digest(root) == meta["root"] and digest(args.image) == meta["image"], "changed inputs")
    data = summarize(args.report, meta)
    (args.report / "report.json").write_text(json.dumps(data, indent=2, sort_keys=True) + "\n")


if __name__ == "__main__":
    main()
