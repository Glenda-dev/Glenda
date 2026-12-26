#!/usr/bin/env python3
"""Run or replay directory lookup timings and permission checks on a private root."""

import argparse
import json
import os
from pathlib import Path
import re
from statistics import median
import subprocess as sp
import tempfile

from vm import build
from console import (Guest, TARGET, check_fixture_fsck, clean, command_interval, copy_layer,
                     digest, require)

CASES = ("stat_sh", "stat_library", "missing", "open_close", "deep_missing")
TMPFS = ("ext4_control", "stat_first", "missing", "create_unlink", "stat_last",
         "missing_dense", "open_last", "create_unlink_dense", "rename_pair", "stat_stride")


def workload(tmpfs, dents):
    if dents:
        return "dents.c", "DENTS"
    return ("tmpfs.c", "TMPFS") if tmpfs else ("path.c", "PATH")


def run(arch, image, output, tmpfs=False, dents=None):
    source, tag = workload(tmpfs, dents)
    output.mkdir(mode=0o700, parents=True, exist_ok=False)
    build(arch, source, output / "vmprobe")
    with tempfile.TemporaryDirectory(dir=output) as temp:
        disk = Path(temp) / "vm.ext4"
        copy_layer(TARGET / "alpine" / arch / "system.ext4", disk)
        commands = b"write ../vmprobe /vmprobe\nset_inode_field /vmprobe mode 0100755\n"
        sp.run(["debugfs", "-w", "-f", "-", disk], cwd=temp, input=commands, check=True)
        with Guest(arch, output / "run", disk, image) as guest:
            guest.expect("/ # ", timeout=180)
            status, console = guest.command("/vmprobe", timeout=240, status=None)
            marker = f"GLENDA_{tag}_PASS"
            require(status == 0 and marker in console.splitlines(), console)
            guest.send("exit 0")
            guest.finish(90)
        with (output / "fsck.log").open("wb") as log:
            sp.run(["e2fsck", "-fn", disk], check=True, stdout=log, stderr=sp.STDOUT,
                   env=dict(os.environ, LC_ALL="C"))
        fsck = dict(layer=digest(disk), log=digest(output / "fsck.log"), returncode=0)
        (output / "fsck.json").write_text(json.dumps(fsck) + "\n")


def directory_samples(raw, text, mode):
    require(mode in ("baseline", "candidate"), "unknown directory probe mode")
    names = ("zero", "short", "high", "high_short", "high_exact", "high_fd", "both_high",
             "null_zero", "null_high_short", "file_zero", "pipe_zero", "path_zero", "invalid_zero")
    width = re.findall(r"^DENTS_WIDTH((?: -?\d+){13})$", text, re.M)
    require(len(width) == raw.count(b"DENTS_WIDTH") == 1 and
            text.splitlines().count("DENTS_EOF 0 0") == raw.count(b"DENTS_EOF") == 1,
            "missing raw getdents64 checks")
    values = list(map(int, width[0].split()))
    # Negative values are Linux errno, not host-dependent Python constants.
    expected = [-22, -22, -22, -22, 24, 24, 24, -22, -22, -20, -20, -9, -9]
    if mode == "baseline":
        expected[2:4], expected[5:7], expected[8] = [24, 24], [-9, -9], -14
    require(values == expected, "wrong raw getdents64 results")
    advanced = re.findall(r"^DENTS_ADVANCED (\d+)$", text, re.M)
    require(advanced == ["12" if mode == "baseline" else "0"]
            and raw.count(b"DENTS_ADVANCED") == 1, "wrong EFAULT cookie behavior")
    samples = re.findall(r"^DENTS_SAMPLE (\d+) (\d+) (\d+) (\d+) (\d+)$", text, re.M)
    require([(int(i), int(t)) for i, t, *_ in samples] ==
            [(i, t) for i in range(2) for t in range(5)]
            and raw.count(b"DENTS_SAMPLE") == len(samples), "wrong directory samples")
    rows = {}
    for i, name in enumerate(("ext4_bin", "tmpfs")):
        group = [(int(n), int(c), int(ns)) for k, t, n, c, ns in samples if int(k) == i]
        entries, calls, _ = group[0]
        # Eight scans. Each ends with one additional EOF call.
        batch = 1 if mode == "baseline" else 8
        expected = 8 * ((entries // 8 + batch - 1) // batch + 1)
        require(entries > 64 and entries % 8 == 0 and (i == 0 or entries == 66 * 8)
                and calls == expected and all(n == entries and c == calls and ns > 0
                                              for n, c, ns in group), "wrong directory counts")
        totals = [ns for n, c, ns in group]
        rows[name] = dict(entries=entries, calls=calls, total_ns=totals,
                          median_us_per_entry=median(totals) / (1000 * entries))
    return dict(mode=mode, fault_advances=int(advanced[0]), scans=8, results=rows,
                width=dict(zip(names, values), eof_zero=0, eof_high=0))


def replay(arch, image, output, tmpfs=False, dents=None):
    source, tag = workload(tmpfs, dents)
    cases = TMPFS if tmpfs else CASES
    directory = output / "run"
    launch = json.loads((directory / "launch.json").read_bytes())
    result = json.loads((directory / "result.json").read_bytes())
    require(launch["arch"] == arch and launch["image"] == digest(image / "glenda.img"),
            "wrong architecture or image")
    if tmpfs or dents:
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
        build(arch, source, binary)
        require(digest(binary) == digest(output / "vmprobe"), "wrong workload")
    inputs = json.loads((directory / "input.json").read_bytes())
    require(len(inputs) == 2 and inputs[1]["data"] == "exit 0\n", "unexpected commands")
    interval, status = command_interval(inputs, raw, "/vmprobe")
    text = interval[:status.start()]
    require(status[1] == "0" and text.splitlines().count(f"GLENDA_{tag}_PASS") == 1,
            "missing permission and freshness checks")
    if dents:
        check_fixture_fsck((output / "fsck.log").read_bytes(), arch)
        require(clean(raw) == (directory / "console.log").read_bytes()
                and not re.search(rb"GLENDA:(?:BLOCK_ERROR|STOP_FAILED|FLUSH(?! status=0\s))", raw),
                "changed directory transcript or unclean shutdown")
        return dict(arch=arch, image=launch["image"], binary=digest(output / "vmprobe"),
                    serial=result["serial"], **directory_samples(raw, text, dents))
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
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--dents", choices=("baseline", "candidate"),
                      help="verify syscall counts and EFAULT offsets for the same directory probe")
    mode.add_argument("--tmpfs", action="store_true", help="measure sparse and dense tmpfs paths")
    args = parser.parse_args()
    if not args.replay:
        run(args.arch, args.image.resolve(), args.output.resolve(), args.tmpfs, args.dents)
    print(json.dumps(replay(args.arch, args.image, args.output, args.tmpfs, args.dents), indent=2))
