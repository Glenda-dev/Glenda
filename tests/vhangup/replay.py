#!/usr/bin/env python3
"""Replay saved vhangup records. The disposable root and live fsck are not retained."""

import argparse
import json
from pathlib import Path
import re
import sys
import tempfile

sys.dont_write_bytecode = True
from guest import IMAGE, TARGET, TRACE, build, digest, require
from console import PLATFORMS, clean, clean_interval, recorded_command

ARCHES = ("x86_64", "aarch64", "riscv64", "loongarch64")


def verify_calls(arch, raw):
    vh, uid, ioctl, write = (153, 105, 16, 1) if arch == "x86_64" else (58, 146, 29, 64)
    program = re.search(rb"GLENDA:IMAGE slot=(\d+) pid=\d+ kind=0 path=/vmprobe detail=", raw)
    require(program is not None, "missing probe image")
    events = [(int(m[1]), int(m[2]), int(m[3], 16), int(m[4], 16), int(m[5], 16))
              for m in TRACE.finditer(raw, program.end())]
    hangups = [e for e in events if e[1] == vh]
    require([e[4] for e in hangups] == [0, (1 << 64) - 1, 0], "wrong vhangup sequence")
    parent, child = hangups[0][0], hangups[1][0]
    require(len({int(program[1]), parent, child}) == 3 and hangups[2][0] == parent,
            "wrong caller")
    observed = []
    for slot, nr, a, b, rc in events:
        if nr == 1010 and slot in (int(program[1]), parent):
            observed.append((slot, nr, b, 0))
        elif nr == vh or nr == uid and slot == child:
            observed.append((slot, nr, a if nr == uid else 0, rc))
        elif nr == ioctl and b in (0x540e, 0x5429, 0x5437):
            observed.append((slot, nr, b, rc))
        elif slot == parent and nr == write and rc == (1 << 64) - 5:
            observed.append((slot, nr, 0, rc))
    eio = (1 << 64) - 5
    require(observed == [
        (int(program[1]), 1010, parent, 0), (parent, vh, 0, 0),
        (parent, ioctl, 0x540e, 0), (parent, ioctl, 0x5429, 0),
        (parent, 1010, child, 0), (child, uid, 1000, 0),
        (child, vh, 0, (1 << 64) - 1), (child, ioctl, 0x5437, (1 << 64) - 25),
        (parent, ioctl, 0x5429, 0), (parent, vh, 0, 0), (parent, write, 0, eio),
        (parent, ioctl, 0x5429, eio), (parent, ioctl, 0x5429, 0), (parent, write, 0, eio),
    ], "unexpected privilege, detach or reopen sequence")
    return vh


def replay(arch, directory, image):
    boot = directory / "run"
    launch, result, inputs = (json.loads((boot / name).read_bytes())
                              for name in ("launch.json", "result.json", "input.json"))
    raw = (boot / "serial.log").read_bytes()
    with tempfile.TemporaryDirectory() as td:
        binary = digest(build(arch, Path(td)))
    require(launch["arch"] == arch and launch["uefi"] == PLATFORMS[arch][1]
            and launch["image"] == digest(image / "glenda.img")
            and launch["manifest"] == digest(image / "boot.index")
            and binary == digest(directory / "probe") and result["returncode"] == 0
            and result["serial"] == digest(boot / "serial.log")
            and clean(raw) == (boot / "console.log").read_bytes(), "inconsistent identity")
    require(len(inputs) == 2 and inputs[1]["data"] == "exit 0\n", "unexpected input")
    start, stop = (row["offset"] for row in inputs)
    require(0 < start < stop < len(raw), "invalid input interval")
    rc, text = recorded_command(boot, "/vmprobe", "/vmprobe")
    require(rc == 0 and text.splitlines().count("VHANGUP_PASS") == 1 and "VHANGUP_FAIL" not in text,
            "guest probe failed")
    nr = verify_calls(arch, raw[start:stop])
    end = clean_interval(raw, stop)
    require(end.endswith(b"GLENDA:ENVIRONMENT_REAPED\n") and b"GLENDA:FLUSH status=0" in end
            and not re.search(rb"GLENDA:(FAIL|BLOCK_ERROR|DENIED|STOP_FAILED|FAULT)", raw),
            "guest shutdown")
    return dict(image=launch["image"], manifest=launch["manifest"], binary=binary,
                serial=result["serial"], syscall=nr, returns=[0, -1, 0], status="pass")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", type=Path, default=IMAGE)
    parser.add_argument("--output", type=Path, default=TARGET / "vhangup")
    parser.add_argument("arches", nargs="+", choices=ARCHES)
    args = parser.parse_args()
    require(len(set(args.arches)) == len(args.arches), "duplicate architecture")
    print(json.dumps({arch: replay(arch, args.output / arch, args.image)
                      for arch in args.arches}, indent=2))
