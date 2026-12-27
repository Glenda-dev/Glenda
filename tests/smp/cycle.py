#!/usr/bin/env python3
"""Temporary scheduler evacuation, restoration, vetoes and shutdown."""
import argparse
import json
from pathlib import Path
import re
import sys
import tempfile

sys.dont_write_bytecode = True
from run import BASE, MACHINES, build, check, digest, launch  # noqa: E402
from receipts import drain  # noqa: E402

SOURCE = Path(__file__).with_suffix(".c")
# active CPUs, target, pinned, shutdown with the target still offline
CASES = [(2, 0, 0, 0), (2, 1, 0, 0), (2, 1, 1, 0), (1, 0, 0, 0), (2, 0, 0, 1)]


def control(lines, target, closing):
    rows = [s for s in lines if s.startswith("GLENDA:CONTROL_WAKE ")]
    expected = 1 if closing else 2
    check(rows == [f"GLENDA:CONTROL_WAKE cpu={target} sent={expected} consumed={expected} "
                   f"waits={expected} cancelled={int(closing)}"], "unbalanced control notification")
    return lines.index(rows[0])


def parse(path, case, *, events=True):
    n, target, pin, closing = case
    lines = path.read_text(errors="replace").splitlines()
    check(not any(s.startswith(("GLENDA:FAIL", "GLENDA:FAULT ", "GLENDA:EXCEPTION"))
                  for s in lines), "guest fault")
    def record(prefix, pattern):
        hits = [line for line in lines if line.startswith(prefix)]
        check(len(hits) == 1, "wrong count " + prefix)
        match = re.fullmatch(prefix + pattern, hits[0])
        check(match, "incorrect " + prefix)
        return (lines.index(hits[0]), *map(int, match.groups()))

    app, narrow, back, before, after = record(
        "SMP_CYCLE ", rf"cpu={target} pin={pin} narrow=(\d+) returned=(\d+) before=(\d+) after=(\d+)")
    count = len([s for s in lines if s.startswith("GLENDA:CYCLE_")])
    exits = [s for s in lines if s.startswith("GLENDA:TRACE t=1 a=1003 ")]
    check(len(exits) == 1 and re.fullmatch(r"GLENDA:TRACE t=1 a=1003 b=0x1 c=0x0 d=0x[0-9a-f]+",
                                         exits[0]), "incorrect exit")
    markers = [exits[0], f"GLENDA:CPU_RETIRED count={n}", "GLENDA:FLUSH status=0",
               "GLENDA:ENVIRONMENT_REAPED"]
    check(all(lines.count(s) == 1 for s in markers) and sorted(markers, key=lines.index) == markers
          and app < lines.index(exits[0]), "retirement order")
    if pin or n == 1:
        reason = "affinity" if pin else "last"
        check(not any(s.startswith("GLENDA:CONTROL_WAKE ") for s in lines), "unexpected control pulse")
        check(count == 1 and not narrow and not back
              and f"GLENDA:CYCLE_BUSY cpu={target} reason={reason}" in lines,
              "expected an explicit veto")
    else:
        start, old = record("GLENDA:CYCLE_CLOSE ", rf"cpu={target} entries=(\d+) remaining={n-1}")
        end, new, turns, ticks = record(
            "GLENDA:CYCLE_END ", rf"cpu={target} entries=(\d+) turns=(\d+) closing={closing} timer_ticks=(\d+)")
        check(count == 3-closing and old > 0 and turns > 0 and ticks > 0 and
              start < app < lines.index(exits[0]) < end < lines.index(markers[1]), "cycle lifetime")
        if events:
            check(start < control(lines, target, closing) < end, "control notification order")
        check(before & (1 << target) and 0 < narrow < 512, "no live evacuation")
        if closing:
            check(old == new and back == after == 0 and turns < 1000000, "premature restart")
        else:
            opened, interval = record("GLENDA:CYCLE_OPEN ", rf"cpu={target} turns=128 timer_ticks=(\d+)")
            check(start < opened < app and turns == 128 and ticks == interval and
                  new > old and 0 < back < 512 and after & (1 << target), "no execution after restart")
    return dict(case=case, digest=digest(path), narrow=narrow, restored=back,
                queues=drain(lines, set(range(n)), 2, 4))


def replay(out):
    meta = json.loads((out / "inputs.json").read_text())
    check(meta["source"] == digest(SOURCE) and meta["arch"] in MACHINES, "workload changed")
    check(len(list(out.glob("*.log"))) == len(CASES), "missing or extra logs")
    return dict(inputs=meta, results=[parse(out / f"cycle-{i}.log", case, events=meta.get("events", False)) for i, case in enumerate(CASES)])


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
        check(actual == (args.replay / "summary.json").read_text(), "changed report")
        print(actual, end="")
        return
    if not (args.arch and args.image):
        parser.error("missing --arch or --image")
    out = args.report
    out.mkdir(parents=True)
    root = args.root or BASE / args.arch / "base.ext4"
    sysroot = args.sysroot or BASE / args.arch / "probe-sysroot"
    meta = dict(arch=args.arch, events=True, image=digest(args.image), root=digest(root),
                source=digest(SOURCE), binaries=[])
    with tempfile.TemporaryDirectory() as td:
        for i, case in enumerate(CASES):
            n, target, pin, closing = case
            app, src = Path(td) / f"app{i}", Path(td) / f"app{i}.c"
            src.write_text(f"#define TARGET {target}\n#define CPUS {n}\n#define PIN {pin}\n"
                           f"#define CLOSING {closing}\n" + SOURCE.read_text())
            build(sysroot, app, args.arch, src)
            meta["binaries"].append(digest(app))
            log = out / f"cycle-{i}.log"
            launch(args.image, root, app, n, log, args.arch,
                   extra=(f"glenda.cpu.cycle={target}",
                          f"glenda.cpu.cycle_turns={1000000 if closing else 128}",
                          "glenda.smp.depth=2", "glenda.smp.batch=4"))
            row = parse(log, case)
            print(case, row["narrow"], row["restored"], flush=True)
    (out / "inputs.json").write_text(json.dumps(meta, indent=2) + "\n")
    (out / "summary.json").write_text(json.dumps(replay(out), indent=2) + "\n")


if __name__ == "__main__":
    main()
