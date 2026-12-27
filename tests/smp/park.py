#!/usr/bin/env python3
"""Exercise static CPU exclusion with the Linux syscall and migration probe."""
import argparse
import json
from pathlib import Path
import sys
import tempfile

sys.dont_write_bytecode = True
from run import BASE, MACHINES, build, check, digest, launch  # noqa: E402
from receipts import drain  # noqa: E402
from syscalls import SOURCE, parse  # noqa: E402


def verify(log, arch, n, target):
    row = parse(log, arch, n, target, True, True)
    lines = log.read_text(errors="replace").splitlines()
    park = f"GLENDA:CPU_PARK cpu={target} sent=1 consumed=1 waits=1 cancelled=0"
    check([s for s in lines if s.startswith("GLENDA:CPU_PARK")] == [park],
          "expected exactly one consumed static shutdown IPI")
    output = next(s for s in lines if s.startswith("SMP_SYSCALLS "))
    order = [output, park, f"GLENDA:CPU_RETIRED count={n-1}", "GLENDA:FLUSH status=0"]
    check(sorted(order, key=lines.index) == order, "park retirement order")
    row["queues"] = drain(lines, set(range(n)) - {target}, 2, 4)
    return row


def replay(out):
    meta = json.loads((out / "inputs.json").read_text())
    n, arch = meta["cpus"], meta["arch"]
    check(n in (2, 4, 8) and arch in MACHINES and meta["source"] == digest(SOURCE),
          "invalid park inputs")
    check(len(list(out.glob("*.log"))) == 2, "unexpected log count")
    return dict(inputs=meta, runs=[verify(out / f"park-{target}.log", arch, n, target)
                                   for target in (0, n-1)])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", type=Path)
    parser.add_argument("--arch", choices=MACHINES)
    parser.add_argument("--cpus", type=int, choices=(2, 4, 8), default=2)
    parser.add_argument("--root", type=Path)
    parser.add_argument("--sysroot", type=Path)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--report", type=Path)
    mode.add_argument("--replay", type=Path)
    args = parser.parse_args()
    if args.replay:
        check(replay(args.replay) == json.loads((args.replay / "summary.json").read_text()),
              "park report changed")
        print("park replay passed")
        return
    if not args.image or not args.arch:
        parser.error("provide --image and --arch")
    out, arch, n = args.report, args.arch, args.cpus
    root = args.root or BASE / arch / "base.ext4"
    sysroot = args.sysroot or BASE / arch / "probe-sysroot"
    out.mkdir(parents=True)
    with tempfile.TemporaryDirectory() as td:
        src, app = Path(td) / "park.c", Path(td) / "park"
        src.write_text(f"#define WORKERS {2*n}\n" + SOURCE.read_text())
        build(sysroot, app, arch, src)
        meta = dict(arch=arch, cpus=n, image=digest(args.image), root=digest(root),
                    source=digest(SOURCE), app=digest(app))
        (out / "inputs.json").write_text(json.dumps(meta, indent=2) + "\n")
        for target in (0, n-1):
            log = out / f"park-{target}.log"
            launch(args.image, root, app, n, log, arch, offline=target)
            verify(log, arch, n, target)
            print(f"CPU {target} parked and retired", flush=True)
    (out / "summary.json").write_text(json.dumps(replay(out), indent=2) + "\n")


if __name__ == "__main__":
    main()
