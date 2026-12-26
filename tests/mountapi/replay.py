#!/usr/bin/env python3
"""Replay saved mountapi records. The disposable root and live fsck are not retained."""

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
    uid, trunc, umount = (105, 77, 166) if arch == "x86_64" else (146, 46, 39)
    program = re.search(rb"GLENDA:IMAGE slot=(\d+) pid=\d+ kind=0 path=/vmprobe detail=", raw)
    require(program is not None, "missing probe image")
    parent = int(program[1])
    forks = [int(m[4], 16) for m in TRACE.finditer(raw, program.end())
             if int(m[1]) == parent and int(m[2]) == 1010]
    require(len(forks) == 1 and forks[0] != parent, "wrong child")
    child = forks[0]
    observed = []
    for m in TRACE.finditer(raw, program.end()):
        slot, n = int(m[1]), int(m[2])
        a, b, rc = (int(m[i], 16) for i in (3, 4, 5))
        if n not in (uid, trunc, umount, 428, 429, 430, 431, 432, 433, 442):
            continue
        if rc >= 1 << 63:
            rc -= 1 << 64
        # Retain real signed fd arguments and lengths. Do not retain pointers.
        if n in (428, 429, 431, 432, 433, 442, trunc):
            a = ((a + 2**31) % 2**32) - 2**31
        elif n != uid:
            a = 0
        if n not in (430, 431, 432, trunc, umount):
            b = 0
        observed.append((slot, n, a, b, rc))
    expected = [
        (child, uid, 65534, 0, 0), (child, 430, 0, 1, -1), (child, 428, -100, 0, -1),
        (child, 428, -100, 0, 3), (child, 433, 3, 0, -1),
    ] + [(parent, *event) for event in [
        (428, -100, 0, -22), (442, -1, 0, -22), (430, 0, 2, -22), (430, 0, 1, -19),
        (431, -1, 6, -22), (431, 512, 6, -9), (430, 0, 1, 3), (432, 3, 1, -22),
        (431, 3, 1, -22), (431, 3, 1, 0), (431, 3, 1, 0), (431, 3, 1, 0),
        (431, 3, 6, 0), (431, 3, 6, -16), (432, 3, 1, 4),
        (442, 5, 0, -22), (442, 5, 0, 0), (429, 5, 0, -22), (429, 5, 0, 0),
        (trunc, 3, 4097, -28), (trunc, 3, 4096, 0), (428, -100, 0, 4), (433, 4, 0, 5),
        (431, 5, 1, 0), (431, 5, 0, 0), (431, 5, 7, 0), (trunc, 3, 4097, 0),
        (umount, 0, 0, -16), (umount, 0, 0, 0),
    ]]
    require(observed == expected, "wrong authority, configuration, attachment, quota or release sequence")
    return len(observed)


def tamper_checks(arch, raw):
    """Reject missing calls and altered results using copies of the real interval."""
    count = 0
    for event in TRACE.finditer(raw):
        if int(event[2]) not in (428, 429, 430, 431, 432, 433, 442):
            continue
        for altered in (raw[:event.start()] + raw[event.end():],
                        raw[:event.start(5)] + b"8a" + raw[event.end(5):]):
            try:
                verify_calls(arch, altered)
            except RuntimeError:
                count += 1
            else:
                raise RuntimeError("accepted an altered mount trace")
    return count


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
    rc, text = recorded_command(boot, "/vmprobe --private-glenda", "/vmprobe")
    require(rc == 0 and text.splitlines().count("MOUNT_API_PASS") == 1 and " errno " not in text,
            "guest probe failed")
    nr = verify_calls(arch, raw[start:stop])
    rejected = tamper_checks(arch, raw[start:stop])
    end = clean_interval(raw, stop)
    require(end.endswith(b"GLENDA:ENVIRONMENT_REAPED\n") and b"GLENDA:FLUSH status=0" in end
            and not re.search(rb"GLENDA:(FAIL|BLOCK_ERROR|DENIED|STOP_FAILED|FAULT)", raw),
            "guest shutdown")
    return dict(image=launch["image"], manifest=launch["manifest"], binary=binary,
                serial=result["serial"], events=nr, rejected=rejected, status="pass")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", type=Path, default=IMAGE)
    parser.add_argument("--output", type=Path, default=TARGET / "mountapi")
    parser.add_argument("arches", nargs="+", choices=ARCHES)
    args = parser.parse_args()
    require(len(set(args.arches)) == len(args.arches), "duplicate architecture")
    print(json.dumps({arch: replay(arch, args.output / arch, args.image)
                      for arch in args.arches}, indent=2))
