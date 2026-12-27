#!/usr/bin/env python3
"""Compare private LP64 UTC clock reads with and without local permission."""
import argparse
import json
from pathlib import Path
import re
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from run import (BASE, COUNTS, MACHINES, build, check, check_amd64_aps,  # noqa: E402
                 check_loongarch_aps, check_remote_calls, digest, launch)
from receipts import drain, records  # noqa: E402
from wide import extract  # noqa: E402
from words import compiler_runtime  # noqa: E402

SOURCE = Path(__file__).with_suffix(".c")
READS = 2048
BUFFERS = ("page", "stack")
OPTIONS = {"off": ("glenda.smp.wall=off",), "on": ("glenda.smp.wall=on",),
           "default": (), "disabled": ("glenda.smp.local=off", "glenda.smp.wall=on")}
# bounds() has six successful offsets, two clocks each and one libc read.
BOUNDARY_MAX = 6 * 2 + 1


def schedule(meta):
    counts = meta["cpus"]
    modes = meta.get("modes", ["off", "on"])
    check(type(modes) is list and modes and len(modes) == len(set(modes))
          and all(mode in OPTIONS for mode in modes), "invalid wall policy comparison")
    check(meta["arch"] in MACHINES and counts and len(set(counts)) == len(counts) and
          all(type(n) is int and n in COUNTS for n in counts) and
          type(meta["rounds"]) is int and 1 <= meta["rounds"] <= 20, "invalid schedule")
    for r in range(meta["rounds"]):
        for i, n in enumerate(counts):
            for buf in (BUFFERS if (r+i) % 2 == 0 else reversed(BUFFERS)):
                for mode in (modes if (r+i) % 2 == 0 else reversed(modes)):
                    yield f"{r}-{n}-{buf}-{mode}.log", n, buf, mode


def parse(path, arch, n, buf, mode):
    lines = path.read_text(errors="replace").splitlines()
    check(not any(re.search(r"panic|GLENDA:(FAIL|FAULT|EXCEPTION|STOP_FAILED|BLOCK_ERROR)", s, re.I)
                  for s in lines), "guest fault")
    check_remote_calls(lines, n, path)
    if arch == "x86_64":
        check_amd64_aps(lines, n, path)
    elif arch == "loongarch64":
        check_loongarch_aps(lines, n)
    check([s.endswith(f" cpus={n}") for s in lines if s.startswith("root=")] == [True],
          "wrong CPU topology")
    rows = extract(lines, "WALL_ROW ", r"(\d+) (\d+) (\d+) (\d+) (\d+) (\d+)")
    done = extract(lines, "WALL_DONE ", r"(\d+) (\d+) (\d+) (\d+)")
    check(len(done) == 1 and len(rows) == 4 and len({r[1] for r in rows}) == 4, "incomplete workers")
    reads, before, after, gate = done[0]
    check(reads == READS and 946684800000000000 <= before <= after and gate > 0, "wrong UTC range")
    for i, (slot, tid, start, stop, low, high) in enumerate(rows):
        check(i == slot and 1 < tid < 1 << 31 and gate <= start < stop and
              before <= low <= high <= after + 999, "invalid worker times")
    exits = [s for s in lines if s.startswith("GLENDA:TRACE t=1 a=1003 ")]
    check(len(exits) == 1 and re.fullmatch(
        r"GLENDA:TRACE t=1 a=1003 b=0x1 c=0x0 d=0x[0-9a-f]+", exits[0]), "probe exit")
    markers = [f"GLENDA:DISPATCH_SET cpus={n} first=0 offline=256", f"WALL_BUFFER {buf}",
               *("WALL_ROW " + " ".join(map(str, row)) for row in rows),
               "WALL_DONE " + " ".join(map(str, done[0])), exits[0],
               f"GLENDA:CPU_RETIRED count={n}", "GLENDA:FLUSH status=0", "GLENDA:ENVIRONMENT_REAPED"]
    check([s for s in lines if s.startswith(("GLENDA:DISPATCH_SET ", "WALL_", "GLENDA:TRACE t=1 a=1003 ",
                                            "GLENDA:CPU_RETIRED ", "GLENDA:FLUSH ",
                                            "GLENDA:ENVIRONMENT_REAPED"))] == markers, "wrong lifecycle")
    online = set(range(n))
    drain(lines, online, 2, 4)
    work = records(lines, "WORK", "entries calls services dispatch timers", online)
    wall = records(lines, "WALL", "enabled calls", online)
    enabled = mode in ("on", "default")
    for i, row in wall.items():
        check(row["enabled"] == int(enabled) and
              row["calls"] <= work[i]["calls"] <= work[i]["entries"], "wrong local accounting")
    hits = sum(r["calls"] for r in wall.values())
    # Require a majority of worker calls even if every boundary call was local.
    check(READS // 2 + BOUNDARY_MAX < hits <= READS + BOUNDARY_MAX if enabled else hits == 0,
          "missing or unauthorized fast path")
    return dict(name=path.name, buffer=buf, mode=mode, cpus=n, sha256=digest(path),
                elapsed_ns=max(r[3] for r in rows)-gate, local_wall=hits, services=sum(r["services"] for r in work.values()),
                by_cpu=[dict(cpu=i, wall=wall[i]["calls"], **work[i]) for i in range(n)])


def capture(args):
    out, arch = args.report, args.arch
    out.mkdir(parents=True)
    apps = {buf: out / f"wall-{buf}" for buf in BUFFERS}
    root = args.root / arch
    disk = root / "base.ext4"
    with tempfile.TemporaryDirectory() as td:
        runtime = [] if arch == "x86_64" else compiler_runtime(args.mirror, args.root, arch, Path(td))
        stack = Path(td) / "stack.c"
        stack.write_bytes(b"#define WALL_STACK 1\n" + SOURCE.read_bytes())
        for buf, app in apps.items():
            source = stack if buf == "stack" else SOURCE
            build(root / "probe-sysroot", app, arch, source, runtime=runtime)
    meta = dict(arch=arch, cpus=args.cpus, rounds=args.rounds, source=digest(SOURCE), modes=args.modes,
                disk=digest(disk), image=digest(args.image), apps={k: digest(v) for k, v in apps.items()})
    (out / "inputs.json").write_text(json.dumps(meta, indent=2) + "\n")
    for name, n, buf, mode in schedule(meta):
        while int(re.search(r"MemAvailable:\s+(\d+)", Path("/proc/meminfo").read_text())[1]) <= (
                args.min_memory_gib << 20):
            time.sleep(5)
        launch(args.image, disk, apps[buf], n, out / name, arch,
               extra=OPTIONS[mode], init="/wall")
        row = parse(out / name, arch, n, buf, mode)
        print(name, row["elapsed_ns"], row["local_wall"], row["services"], flush=True)
    check(meta["image"] == digest(args.image) and meta["disk"] == digest(disk), "changed media")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--arch", choices=MACHINES)
    p.add_argument("--root", type=Path, default=BASE)
    p.add_argument("--image", type=Path)
    p.add_argument("--mirror", type=Path, default=BASE.parent / "selfhost-apk")
    p.add_argument("--cpus", nargs="+", type=int, choices=COUNTS, default=[1, 4])
    p.add_argument("--modes", nargs="+", choices=OPTIONS, default=["off", "on"])
    p.add_argument("--rounds", type=int, choices=range(1, 21), default=1)
    p.add_argument("--min-memory-gib", type=int, default=6)
    group = p.add_mutually_exclusive_group(required=True)
    group.add_argument("--report", type=Path)
    group.add_argument("--replay", type=Path)
    args = p.parse_args()
    out = args.report or args.replay
    if args.report:
        if not args.arch or not args.image:
            p.error("--report requires --arch and --image")
        capture(args)
    meta = json.loads((out / "inputs.json").read_text())
    apps = {buf: digest(out / f"wall-{buf}") for buf in BUFFERS}
    check(meta["source"] == digest(SOURCE) and meta["apps"] == apps and
          len(set(apps.values())) == len(BUFFERS), "changed or duplicated probe")
    runs = [parse(out / name, meta["arch"], n, buf, mode) for name, n, buf, mode in schedule(meta)]
    check(len(list(out.glob("*.log"))) == len(runs), "extra logs")
    data = json.dumps(dict(inputs=meta, runs=runs), indent=2) + "\n"
    if args.report:
        (out / "summary.json").write_text(data)
    else:
        check((out / "summary.json").read_text() == data, "changed evidence")
        print(data, end="")


if __name__ == "__main__":
    main()
