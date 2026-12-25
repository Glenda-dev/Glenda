#!/usr/bin/env python3
"""Run or replay directory lookup timings and permission checks on a private root."""

import argparse
import json
from pathlib import Path
import re
from statistics import median
import subprocess as sp
import tempfile

from vm import build
from console import Guest, TARGET, copy_layer, digest, command_interval, require

CASES = ("stat_sh", "stat_library", "missing", "open_close", "deep_missing")
TMPFS = ("ext4_control", "stat_first", "missing", "create_unlink", "stat_last",
         "missing_dense", "open_last", "create_unlink_dense", "rename_pair", "stat_stride")


def run(arch, image, output, tmpfs=False):
    output.mkdir(mode=0o700, parents=True, exist_ok=False)
    build(arch, "tmpfs.c" if tmpfs else "path.c", output / "vmprobe")
    with tempfile.TemporaryDirectory(dir=output) as temp:
        disk = Path(temp) / "vm.ext4"
        copy_layer(TARGET / "alpine" / arch / "system.ext4", disk)
        commands = b"write ../vmprobe /vmprobe\nset_inode_field /vmprobe mode 0100755\n"
        sp.run(["debugfs", "-w", "-f", "-", disk], cwd=temp, input=commands, check=True)
        with Guest(arch, output / "run", disk, image) as guest:
            guest.expect("/ # ", timeout=180)
            status, console = guest.command("/vmprobe", timeout=240, status=None)
            marker = "GLENDA_TMPFS_PASS" if tmpfs else "GLENDA_PATH_PASS"
            require(status == 0 and marker in console.splitlines(), console)
            guest.send("exit 0")
            guest.finish(90)
        with (output / "fsck.log").open("wb") as log:
            sp.run(["e2fsck", "-fn", disk], check=True, stdout=log, stderr=sp.STDOUT)
        fsck = dict(layer=digest(disk), log=digest(output / "fsck.log"), returncode=0)
        (output / "fsck.json").write_text(json.dumps(fsck) + "\n")


def replay(arch, image, output, tmpfs=False):
    cases, tag = (TMPFS, "TMPFS") if tmpfs else (CASES, "PATH")
    directory = output / "run"
    launch = json.loads((directory / "launch.json").read_bytes())
    result = json.loads((directory / "result.json").read_bytes())
    require(launch["arch"] == arch and launch["image"] == digest(image / "glenda.img"),
            "wrong architecture or image")
    if tmpfs:
        cmd = launch["command"]
        require(launch["manifest"] == digest(image / "boot.index")
                and cmd.count("-smp") == 1 and cmd[cmd.index("-smp") + 1] == "1"
                and cmd.count("-m") == 1 and cmd[cmd.index("-m") + 1] == "2048",
                "wrong manifest or VM size")
        fsck = json.loads((output / "fsck.json").read_bytes())
        require(fsck == dict(layer=result["layer"], log=digest(output / "fsck.log"), returncode=0)
                and fsck["layer"] and (output / "fsck.log").stat().st_size, "wrong fsck evidence")
    serial = directory / "serial.log"
    raw = serial.read_bytes()
    require(result["returncode"] == 0 and result["serial"] == digest(serial)
            and b"GLENDA:FAIL" not in raw and b"GLENDA:ENVIRONMENT_REAPED" in raw
            and b"GLENDA:FLUSH status=0" in raw, "invalid serial evidence or shutdown")
    with tempfile.TemporaryDirectory() as temp:
        binary = Path(temp) / "vmprobe"
        build(arch, "tmpfs.c" if tmpfs else "path.c", binary)
        require(digest(binary) == digest(output / "vmprobe"), "wrong workload")
    inputs = json.loads((directory / "input.json").read_bytes())
    require(len(inputs) == 2 and inputs[1]["data"] == "exit 0\n", "unexpected commands")
    interval, status = command_interval(inputs, raw, "/vmprobe")
    text = interval[:status.start()]
    require(status[1] == "0" and text.splitlines().count(f"GLENDA_{tag}_PASS") == 1,
            "missing permission and freshness checks")
    samples = re.findall(rf"^{tag}_SAMPLE (\d+) (\d+) (\d+)$", text, re.M)
    require([(int(i), int(t)) for i, t, ns in samples] ==
            [(i, t) for i in range(len(cases)) for t in range(5)]
            and raw.count(b"PATH_SAMPLE") + raw.count(b"TMPFS_SAMPLE") == len(samples)
            and all(int(ns) > 0 for i, t, ns in samples), "wrong samples")
    rows = {}
    for i, name in enumerate(cases):
        totals = [int(ns) for k, t, ns in samples if int(k) == i]
        rows[name] = dict(total_ns=totals, median_us=median(totals) / 120000)
    return dict(arch=arch, image=launch["image"], binary=digest(output / "vmprobe"),
                serial=result["serial"], operations=120, results=rows)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=("aarch64", "riscv64", "x86_64"))
    parser.add_argument("--image", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--replay", action="store_true")
    parser.add_argument("--tmpfs", action="store_true", help="measure sparse and dense tmpfs paths")
    args = parser.parse_args()
    if not args.replay:
        run(args.arch, args.image.resolve(), args.output.resolve(), args.tmpfs)
    print(json.dumps(replay(args.arch, args.image, args.output, args.tmpfs), indent=2))
