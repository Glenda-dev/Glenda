#!/usr/bin/env python3
"""Exercise the same supervisor RNG grant at two DT-discovered locations."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
from relocate import ROOT, check, devices, firmware, kernel_args, relocated


def evidence(log):
    data = log.read_bytes()
    lines = data.decode(errors="replace").splitlines()
    rng = [line for line in lines if line.startswith("GLENDA:RESOURCE instance=3 virtio=4 ")]
    check(len(rng) == 1, "missing unique RNG")
    match = re.search(r" irq=(\d+) ", rng[0])
    check(match and int(match[1]) > 0, "missing RNG interrupt")
    irq = int(match[1])
    event = f"GLENDA:IRQ virtio-rng irq={irq} vector claim ack complete"
    events = [line for line in lines if line.startswith("GLENDA:IRQ ")]
    check(events and all(line == event for line in events), "wrong vector or line")
    retired = f"GLENDA:PLIC_RETIRED irq={irq} seq={len(events)} mask=drained unbind=restored"
    markers = [rng[0], event, retired, "GLENDA:FLUSH status=0", "GLENDA:ENVIRONMENT_REAPED"]
    check(all(lines.count(line) == 1 for line in markers if line != event)
          and not any(line.startswith(("GLENDA:FAIL", "GLENDA:EXCEPTION")) for line in lines),
          "missing drain or clean shutdown")
    indices = [lines.index(line) for line in markers]
    check(indices == sorted(indices) and event not in lines[indices[2]:], "late delivery")
    return dict(irq=irq, events=len(events), records=markers, sha256=hashlib.sha256(data).hexdigest())


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", type=Path)
    parser.add_argument("--root", type=Path, default=ROOT / "target/alpine/riscv64/base.ext4")
    parser.add_argument("--report", type=Path)
    parser.add_argument("--replay", type=Path)
    args = parser.parse_args()
    report = args.replay or args.report
    if not report or not (args.replay or args.image):
        parser.error("supply --image and --report, or --replay")
    if not args.replay:
        report.mkdir(parents=True)
    results = []
    for name, setup in (("normal", devices), ("moved", relocated), ("fragmented", devices)):
        log = report / (name + ".log")
        if not args.replay:
            with tempfile.TemporaryDirectory() as td, log.open("xb") as out:
                options = setup("riscv64", args.root)
                if name == "fragmented":
                    pos = next(i for i, arg in enumerate(options) if arg.startswith("virtio-rng-device,"))
                    options[pos] += ",max-bytes=8,period=10"
                i = options.index("-drive") + 1
                options[i] = "snapshot=on," + options[i]
                cmd = (firmware("riscv64", args.image, Path(td), 1) + options
                       + kernel_args("init=/bin/true glenda.log=audit", verbose=True)
                       + ["-accel", "tcg"])
                subprocess.run(cmd, stdin=subprocess.DEVNULL, stdout=out,
                               stderr=subprocess.STDOUT, timeout=120, check=True)
        results.append(dict(name=name, **evidence(log)))
    check(results[0]["irq"] != results[1]["irq"], "fixed line")
    check(results[2]["events"] == 4, "missing rearmed IRQ")
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
