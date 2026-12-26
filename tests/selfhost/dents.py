#!/usr/bin/env python3
"""Replay all 24 getdents64 boots, or use --run to collect a fresh series first."""

import argparse
import json
import os
from pathlib import Path
import re
from statistics import median
import subprocess
import sys

from path import replay
from console import PLATFORMS, digest, require

ARCHES = ("aarch64", "riscv64", "x86_64")
MODES = ("baseline", "candidate")
ORDER = (MODES, MODES[::-1]) * 2
CASES = ("ext4_bin", "tmpfs")


def series():
    return [(arch, i, mode) for arch in ARCHES
            for i, pair in enumerate(ORDER, 1) for mode in pair]


def collect(root, images):
    os.umask(0o077)
    root.mkdir(parents=True, mode=0o700)
    with (root / "sequence").open("x") as sequence:
        for arch, i, mode in series():
            print(arch, i, mode, file=sequence, flush=True)
            output = root / arch / str(i) / mode
            output.parent.mkdir(parents=True, exist_ok=True)
            command = [sys.executable, "-B", Path(__file__).with_name("path.py"), arch, "--dents", mode,
                       "--image", images[mode], "--output", output]
            with output.with_suffix(".log").open("xb") as log:
                subprocess.run(command, check=True, stdout=log, stderr=subprocess.STDOUT)
            with output.with_suffix(".json").open("xb") as summary:
                subprocess.run([*command, "--replay"], check=True, stdout=summary)


def schedule(root):
    expected = series()
    require((root / "sequence").read_text().splitlines() ==
            [f"{arch} {i} {mode}" for arch, i, mode in expected], "wrong or incomplete sequence")
    directories = {root / arch / str(i) / mode for arch, i, mode in expected}
    require({p.parent.parent for p in root.rglob("run/launch.json")} == directories
            and all(p.with_suffix(".json").is_file() and p.with_suffix(".log").is_file()
                    for p in directories), "incomplete or extra runs")
    return expected


def claim(seen, serial, command):
    require(serial not in seen and command not in seen, "reused serial or command tag")
    seen.update((serial, command))


def launch_args(arch, image, output):
    launch = json.loads((output / "run/launch.json").read_bytes())
    cmd = launch["command"].copy()
    require(launch["uefi"] == PLATFORMS[arch][1] and Path(cmd[0]).name == "qemu-system-" + arch
            and "-enable-kvm" not in cmd and not any("accel=" in arg for arg in cmd)
            and cmd.count("-accel") == int(arch == "x86_64")
            and (arch != "x86_64" or cmd[cmd.index("-accel")+1] == "tcg")
            and re.fullmatch("[a-f0-9]{64}", launch["layer"]), "wrong launch identity")
    esp = "if=none,format=raw,readonly=on,id=esp,file=" + str(image / "glenda.img").replace(",", ",,")
    prefix = "if=none,format=raw,id=root,file="
    disks = [s for s in cmd if s.startswith(prefix)]
    require(cmd.count(esp) == len(disks) == 1, "wrong boot or root device")
    disk = Path(disks[0][len(prefix):].replace(",,", ","))
    require(disk.name == "vm.ext4" and disk.parent.parent == output, "wrong private layer")
    for arg, key in ((esp, "esp"), (disks[0], "disk"),
                     ("if=pflash,format=raw,file=" +
                      str(output / "run" / f"{arch}-vars.fd").replace(",", ",,"), "vars")):
        require(cmd.count(arg) == 1, "wrong per-boot device")
        cmd[cmd.index(arg)] = key
    return cmd


def read_boot(arch, output, image, mode, seen):
    args = launch_args(arch, image, output)
    result = replay(arch, image, output, dents=mode)
    summary = output.with_suffix(".json").read_bytes()
    require(summary and json.loads(summary) == result and
            output.with_suffix(".log").read_bytes().endswith(summary), "stale invocation or summary")
    inputs = json.loads((output / "run/input.json").read_bytes())
    claim(seen, result["serial"], inputs[0]["data"])
    raw = (output / "run/serial.log").read_bytes()
    require(raw.count(b"Glenda UEFI: verified boot payloads") == 1 and
            raw.count(b"GLENDA_DENTS_PASS") == 1 and raw.count(b"GLENDA:ENVIRONMENT_REAPED") == 1,
            "missing verification or repeated guest transcript")
    return args, result


def summarize(boots):
    require(len(boots) == 8 and [b["mode"] for b in boots] == [m for pair in ORDER for m in pair]
            and len({b["binary"] for b in boots}) == 1, "different probe or order")
    widths = {}
    for b in boots:
        require(widths.setdefault(b["mode"], b["width"]) == b["width"], "inconsistent width results")
    rows = {}
    for name in CASES:
        entries = {b["results"][name]["entries"] for b in boots}
        require(len(entries) == 1, "different workloads")
        case = rows[name] = dict(entries_per_trial=entries.pop())
        for mode in MODES:
            samples = [b["results"][name] for b in boots if b["mode"] == mode]
            times = [r["median_us_per_entry"] for r in samples]
            case[mode] = dict(calls_per_trial=samples[0]["calls"], boot_medians_us_per_entry=times,
                              median_us_per_entry=median(times), range_us_per_entry=[min(times), max(times)])
    return dict(probe=boots[0]["binary"], width=widths, cases=rows, boots=[
        dict(pair=i//2 + 1, mode=b["mode"], serial=b["serial"], fault_advances=b["fault_advances"],
             total_ns={name: b["results"][name]["total_ns"] for name in CASES})
        for i, b in enumerate(boots)])


def report(root, images):
    plan = schedule(root)
    ids = {mode: {name: digest(image / name) for name in ("glenda.img", "boot.index", "kernel.fatelf")}
           for mode, image in images.items()}
    require(len({i["kernel.fatelf"] for i in ids.values()}) == 1 and
            all(len({i[k] for i in ids.values()}) == 2 for k in ("glenda.img", "boot.index")),
            "expected two distinct images with a common kernel")
    seen, commands = set(), {}
    records = {arch: [] for arch in ARCHES}
    for arch, i, mode in plan:
        args, boot = read_boot(arch, root / arch / str(i) / mode, images[mode], mode, seen)
        require(args == commands.setdefault(arch, args) and boot["image"] == ids[mode]["glenda.img"],
                "changed guest configuration or image")
        records[arch].append(boot)
    return dict(guest=dict(accelerator="TCG", vcpus=1, memory_mib=2048),
                scans_per_trial=8, trials_per_boot=5, images=ids, source=digest(Path(__file__).with_name("dents.c")),
                architectures={a: summarize(records[a]) for a in ARCHES})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("--run", action="store_true", help="collect into a new directory before replay")
    for mode in MODES:
        parser.add_argument("--" + mode, required=True, type=Path)
    args = parser.parse_args()
    root = args.root.resolve()
    images = {m: getattr(args, m).resolve(strict=True) for m in MODES}
    if args.run:
        collect(root, images)
    print(json.dumps(report(root, images), indent=2))
