#!/usr/bin/env python3
"""Measure ext4 allocation and overwrite costs on disposable Alpine volumes."""

import argparse
import hashlib
import json
from pathlib import Path
import re
from statistics import median
import struct
import subprocess as sp
import sys
import tempfile

sys.dont_write_bytecode = True
from vm import build
from console import Guest, command_interval, copy_layer, digest, require
from recovery import BLOCK, MAGIC, inspect


def payload():
    return bytes((i * 73 + (i >> 12) + (i >> 20)) & 255 for i in range(4 << 20))


def commits(raw):
    rows = [tuple(map(int, row)) for row in re.findall(
        rb"^GLENDA:COMMIT seq=(\d+) blocks=(\d+)\r?$", raw, re.M)]
    require(rows and len(rows) == raw.count(b"GLENDA:COMMIT ") and all(0 < n <= 4085 and seq == rows[0][0]+j
                         for j, (seq, n) in enumerate(rows)), "invalid commit sequence")
    return rows


def journal(layer, rows):
    # A clean checkpoint leaves its last descriptor and commit on disk,
    # outside the active log. Read only their 12-byte headers.
    state = inspect(layer)
    seq, count = rows[-1]
    require(state["sequence"] == seq+1, "journal sequence disagrees with serial log")
    start = state["journal_block"]+1
    end = start+count+(count+507)//508
    headers = []
    with layer.open("rb") as f:
        for pos, kind in ((start, 1), (end, 2)):
            f.seek(pos*BLOCK)
            header = struct.unpack(">III", f.read(12))
            require(header == (MAGIC, kind, seq), "wrong JBD2 header")
            headers.append([pos, *header])
    return dict(sequence=state["sequence"], start=state["start"],
                needs_recovery=state["needs_recovery"], headers=headers)


def run(arch, disk, image, output, overwrite):
    output.mkdir(mode=0o700, parents=True, exist_ok=False)
    require(disk.stat().st_size == 256 << 20, "expected a 256 MiB root")
    build(arch, "ext4.c", output / "vmprobe")
    program = "/vmprobe overwrite" if overwrite else "/vmprobe"
    data = payload()
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp).resolve()
        layer = work / "vm.ext4"
        copy_layer(disk, layer)
        (work / "vm.data").write_bytes(data)
        (work / "vmprobe").write_bytes((output / "vmprobe").read_bytes())
        sp.run(["debugfs", "-w", "-f", "-", layer], cwd=work, check=True, input=(
            b"write vmprobe /vmprobe\nset_inode_field /vmprobe mode 0100755\n"
            b"write vm.data /vm.data\n"))
        before = inspect(layer)
        with Guest(arch, output / "run", layer, image) as guest:
            guest.expect("/ # ", 180)
            guest.command(program, 240)
            guest.send("exit 0")
            guest.finish(90)
        rows = commits((output / "run/serial.log").read_bytes())
        require(rows[0][0] == before["sequence"], "unexpected initial sequence")
        state = journal(layer, rows)
        sp.run(["e2fsck", "-fn", layer], check=True, stdout=sp.DEVNULL)
        actual = sp.check_output(["debugfs", "-R", "cat /compile.out", layer])
        require(actual == data + data[:37], "incorrect persisted output")
        report = dict(mode="overwrite" if overwrite else "cycle", journal=state,
                      base=digest(disk), output=hashlib.sha256(actual).hexdigest(),
                      program=digest(output / "vmprobe"), fsck=0)
        (output / "ext4.json").write_text(json.dumps(report, indent=2)+"\n")


def replay(output):
    report = json.loads((output / "ext4.json").read_bytes())
    d = output / "run"
    raw = (d / "serial.log").read_bytes()
    launch = json.loads((d / "launch.json").read_bytes())
    result = json.loads((d / "result.json").read_bytes())
    inputs = json.loads((d / "input.json").read_bytes())
    require(result["returncode"] == 0 and digest(d / "serial.log") == result["serial"]
            and report["program"] == digest(output / "vmprobe"), "bad run or digest")
    require(b"GLENDA:FAIL" not in raw and b"GLENDA:ENVIRONMENT_REAPED" in raw
            and b"GLENDA:FLUSH status=0" in raw and b"GLENDA:MEMORY_RETURNED" in raw,
            "guest shutdown failed")
    require(raw.count(b"GLENDA:SYNC_STATS ") == 1
            and re.search(rb"^GLENDA:SYNC_STATS count=1 barriers=6 ", raw, re.M),
            "unexpected shutdown barrier count")
    require(len(inputs) == 2 and inputs[-1]["data"] == "exit 0\n", "unexpected input")
    mode = report["mode"]
    require(mode in ("cycle", "overwrite"), "bad mode")
    cmd = "/vmprobe overwrite" if mode == "overwrite" else "/vmprobe"
    text, status = command_interval(inputs, raw, cmd)
    require(status[1] == "0" and text[:status.start()].splitlines().count("GLENDA_VM_PASS") == 1,
            "probe failed")
    samples = []
    for line in text[:status.start()].splitlines():
        if line.startswith(("EXT ", "OVERWRITE ")):
            marker, *fields = line.split()
            require(marker == ("EXT" if mode == "cycle" else "OVERWRITE"), "mixed modes")
            samples.append(list(map(int, fields)))
    keys = [65536]*3+[4194304]*3 if mode == "cycle" else list(range(7))
    require([s[0] for s in samples] == keys and all(len(s) == (5 if mode == "cycle" else 2)
            and min(s[1:]) > 0 for s in samples), "bad sample count or fields")
    data = payload()
    require(report["fsck"] == 0 and report["output"] == hashlib.sha256(data+data[:37]).hexdigest(),
            "failed disk checks")
    rows = commits(raw)
    seq, count = rows[-1]
    log = report["journal"]
    first, last = log["headers"]
    require(log["start"] == 0 and not log["needs_recovery"] and log["sequence"] == seq+1
            and first == [32802, MAGIC, 1, seq]
            and last == [32802+count+(count+507)//508, MAGIC, 2, seq], "invalid checkpoint")
    groups = [samples[:3], samples[3:]] if mode == "cycle" else [samples]
    medians = [list(map(median, zip(*(s[1:] for s in group)))) for group in groups]
    return dict(arch=launch["arch"], image=launch["image"], samples_us=samples,
                medians_us=medians, commits=rows, **report)


def profile(path):
    args = json.loads((path / "run/launch.json").read_bytes())["command"]
    # Only the temporary volume, ESP and private UEFI variables may differ.
    return [re.sub(r",file=[^,]*/(glenda\.img|vm\.ext4|[^/,]*-vars\.fd)$",
                   r",file=\1", arg) for arg in args]


def compare_runs(base, trial, images=None):
    a, b = replay(base), replay(trial)
    require(a["image"] != b["image"] and profile(base) == profile(trial)
            and all(a[k] == b[k] for k in ("arch", "base", "mode", "program",
                                            "output", "commits", "journal")),
            "unmatched workloads or journal commits")
    if images:
        left, right = images
        for image, report in zip(images, (a, b), strict=True):
            require(digest(image / "glenda.img") == report["image"], "wrong media")
        names = {p.name for p in left.glob("m*.fat")}
        require(len(names) == 24 and names == {p.name for p in right.glob("m*.fat")},
                "unexpected service set")
        names.update(("kernel.fatelf", "bindings.json", "BOOTAA64.EFI", "BOOTRISCV64.EFI", "BOOTX64.EFI"))
        require({name for name in names if digest(left/name) != digest(right/name)}
                == {"m0000008.fat"}, "expected only the ext4 service to differ")
    return dict(base=a, trial=b)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="action", required=True)
    boot = sub.add_parser("run")
    boot.add_argument("arch", choices=("aarch64", "riscv64", "x86_64"))
    for field in ("disk", "image", "output"):
        boot.add_argument("--"+field, required=True, type=Path)
    boot.add_argument("--overwrite", action="store_true")
    compare = sub.add_parser("compare")
    compare.add_argument("base", type=Path)
    compare.add_argument("trial", type=Path)
    compare.add_argument("--images", type=Path, nargs=2, metavar=("BASE_IMAGE", "TRIAL_IMAGE"))
    args = parser.parse_args()
    if args.action == "run":
        run(args.arch, args.disk.resolve(), args.image.resolve(), args.output.resolve(), args.overwrite)
        print(json.dumps(replay(args.output)))
    else:
        print(json.dumps(compare_runs(args.base, args.trial, args.images), indent=2))
