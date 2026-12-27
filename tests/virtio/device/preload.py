#!/usr/bin/env python3
"""Compare warm-cache root preload depths in one TCG image, both orders."""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import statistics
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "smp"))
from run import BASE, MACHINES, build, check, devices, digest, firmware, kernel_args  # noqa: E402

ORDER = [1, 2, 4, 8, 8, 4, 2, 1]


def parse(path, size, width):
    lines = path.read_text(errors="replace").splitlines()
    markers = [s for s in lines if s.startswith("GLENDA:ROOT_READ ")]
    check(len(markers) == 1, "expected one preload")
    m = re.fullmatch(r"GLENDA:ROOT_READ bytes=(\d+) ticks=(\d+) hz=(\d+) chains=(\d+) kicks=(\d+) batch=(\d+)", markers[0])
    check(m, "malformed preload")
    length, ticks, hz, chains, kicks, actual = map(int, m.groups())
    check(size == length == chains * (4 << 20) and kicks * width == chains
          and width == actual and ticks and hz, "incomplete batch")
    expected = [f"GLENDA:ROOT_DEVICE bytes={size}", markers[0], "GLENDA:JOURNAL status=0",
                "GLENDA:MOUNT root=2", "GLENDA:FLUSH status=0", "TEST_ROOT_LOADED",
                "GLENDA:CPU_RETIRED count=2", "GLENDA:FLUSH status=0",
                "GLENDA:ENVIRONMENT_REAPED"]
    check([s for s in lines if s in expected] == expected, "mount/sync/teardown")
    check(not any(s.startswith(("GLENDA:FAIL", "GLENDA:BLOCK_ERROR", "GLENDA:STOP_FAILED"))
                  for s in lines), "device failure")
    return dict(width=width, ticks=ticks, hz=hz, kicks=kicks, chains=chains,
                ms=round(ticks * 1000 / hz, 4), log=digest(path))


def replay(out):
    meta = json.loads((out / "inputs.json").read_text())
    rows = []
    size = meta.get("queue_size")
    order = ([8] if size else ORDER) * meta["rounds"]
    check(meta["arch"] in MACHINES and order and len(order) == len(meta["runs"])
          and len(order) == len(list(out.glob("*.log"))), "trial count")
    for index, width in enumerate(order):
        trial = meta["runs"][index]
        check(trial["cache_bytes"] == meta["size"], "not a warm run")
        actual = min(width, size // 4) if size else width
        rows.append(parse(out / f"{index}-{width}.log", meta["size"], actual))
    medians = {str(w): statistics.median(r["ms"] for r in rows if r["width"] == w)
               for w in sorted({r["width"] for r in rows})}
    return dict(inputs=meta, rows=rows, median_ms=medians)


def measure(args):
    image = args.image.resolve()
    root = args.root or BASE / args.arch / "base.ext4"
    sysroot = args.sysroot or BASE / args.arch / "probe-sysroot"
    out = args.report
    out.mkdir(parents=True)
    src = out / "probe.c"
    src.write_text('#include <unistd.h>\nint main(void){sync();return write(1,"TEST_ROOT_LOADED\\n",17)!=17;}\n')
    app = out / "probe"
    build(sysroot, app, args.arch, src)
    meta = dict(arch=args.arch, image=digest(image), root=digest(root), size=root.stat().st_size,
                app=digest(app), rounds=args.rounds, runs=[])
    if args.queue_size:
        meta["queue_size"] = args.queue_size
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        layer = tmp / "layer.ext4"
        shutil.copyfile(root, layer)
        result = sp.check_output(["debugfs", "-w", "-R", f"write {app.resolve()} /preload", layer])
        check(b"Allocated inode:" in result, "install probe")
        check(sp.check_output(["debugfs", "-R", "cat /preload", layer]) == app.read_bytes(),
              "invalid probe")
        meta["layer"] = digest(layer)
        order = [8] if args.queue_size else ORDER
        for index, width in enumerate(order * args.rounds):
            while args.min_free and int(Path("/proc/meminfo").read_text().split("MemAvailable:")[1].split()[0]) < args.min_free * 1024:
                time.sleep(5)
            command = firmware(args.arch, image, tmp, 2) + devices(args.arch, layer, snapshot=True)
            if args.queue_size:
                pos, = [j for j, arg in enumerate(command) if ",drive=root," in arg]
                command[pos] += f",queue-size={args.queue_size}"
            command += kernel_args(f"init=/preload glenda.log=audit glenda.blk.batch={width}", verbose=True)
            if "-accel" not in command:
                command += ["-accel", "tcg"]
            check(command[command.index("-accel") + 1] == "tcg", "TCG required")
            check(digest(layer) == meta["layer"], "changed source layer")
            resident = int(sp.check_output(["fincore", "-bn", "-o", "RES", layer]))
            meta["runs"].append(dict(cache_bytes=resident, load_1m=os.getloadavg()[0], argv=command))
            log = out / f"{index}-{width}.log"
            with log.open("xb") as f:
                sp.run(command, stdin=sp.DEVNULL, stdout=f, stderr=sp.STDOUT, timeout=150, check=True)
            actual = min(width, args.queue_size // 4) if args.queue_size else width
            print(index, actual, parse(log, meta["size"], actual)["ms"], flush=True)
        check(digest(layer) == meta["layer"] and digest(root) == meta["root"], "modified layer")
    (out / "inputs.json").write_text(json.dumps(meta, indent=2) + "\n")
    result = replay(out)
    (out / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
    print(result["median_ms"])


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--arch", choices=MACHINES)
    p.add_argument("--image", type=Path)
    p.add_argument("--root", type=Path)
    p.add_argument("--sysroot", type=Path)
    p.add_argument("--queue-size", type=int, choices=(4, 8, 16, 32),
                   help="request eight reads from a limited root queue instead of the width sweep")
    p.add_argument("--rounds", type=int, default=1)
    p.add_argument("--min-free", type=int, default=0, help="minimum available host RAM in MiB")
    choice = p.add_mutually_exclusive_group(required=True)
    choice.add_argument("--report", type=Path)
    choice.add_argument("--replay", type=Path)
    args = p.parse_args()
    if args.replay:
        actual = json.dumps(replay(args.replay), indent=2) + "\n"
        check(actual == (args.replay / "summary.json").read_text(), "changed evidence")
        print(actual, end="")
    elif args.arch and args.image and args.rounds > 0:
        measure(args)
    else:
        p.error("--arch, --image and positive rounds required")


if __name__ == "__main__":
    main()
