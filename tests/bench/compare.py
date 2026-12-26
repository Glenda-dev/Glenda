#!/usr/bin/env python3
"""Run alternating firmware boots and compare verified guest measurements."""

import argparse
from collections import Counter
import json
import os
from pathlib import Path
import re
from statistics import geometric_mean, median
import sys

sys.dont_write_bytecode = True
import guest  # noqa: E402
from console import TRACE, clean, command_interval, digest, require  # noqa: E402

ARCHES = ("aarch64", "riscv64")
THREE = (*ARCHES, "x86_64")
SUPPORTED = guest.ARCHES
SIDES = ("before", "after")
FILES = ("bench.json", "run/launch.json", "run/result.json", "run/serial.log", "run/input.json")


def complete_set(arches):
    # Match Alpine's mandatory pair and optional AMD64 and LoongArch64 slices.
    return set(ARCHES) <= set(arches) <= set(SUPPORTED)


def read_boot(arch, path, base, offsets=False, fragmented=False):
    data = json.loads((path / "bench.json").read_text())
    launch = json.loads((path / "run/launch.json").read_text())
    result = json.loads((path / "run/result.json").read_text())
    inputs = json.loads((path / "run/input.json").read_text())
    hashes = {name: digest(path / name) for name in FILES}
    require(launch["arch"] == data["arch"] == arch and launch["image"] == data["image_sha256"],
            f"{path}: wrong launch")
    require(result["returncode"] == 0 and result["serial"] == hashes["run/serial.log"],
            f"{path}: invalid serial log or failed shutdown")
    require([i["data"].split(";")[0].strip() for i in inputs] == ["/bench", "sleep 3", "exit 0"],
            f"{path}: unexpected guest commands")
    raw = (path / "run/serial.log").read_bytes()
    bench, status = command_interval(inputs, raw, "/bench")
    _, sleep_status = command_interval(inputs, raw, "sleep 3")
    require(status[1] == sleep_status[1] == "0" and inputs[-1]["data"] == "exit 0\n",
            f"{path}: failed workload or idle command")
    # A working libc fallback can hide an unimplemented syscall. Preserve
    # baseline fallbacks, but reject new samples that still depend on one.
    missing = Counter(int(m[2]) for m in TRACE.finditer(raw)
                      if int(m[2]) < 1000 and int(m[5], 16) == 2**64 - 38)
    serial = clean(raw).decode(errors="replace")
    stats = guest.checkpoints(serial, offsets, fragmented)
    if fragmented:
        guest.verify_layout(data["layout"], result["layer"])
    if "checkpoints" in data:
        require(stats == data["checkpoints"], f"{path}: inconsistent checkpoint evidence")
    require(b"GLENDA:ENVIRONMENT_REAPED" in raw[inputs[-1]["offset"]:]
            and "GLENDA:FAIL" not in serial, f"{path}: incomplete shutdown")
    require(guest.parse_results(bench[:status.start()], offsets, fragmented) == data["results"]
            == guest.parse_results(serial, offsets, fragmented),
            f"{path}: inconsistent samples")
    require(data["binary_sha256"] == digest(path / "bench"), f"{path}: wrong workload PIE")
    require(data["backend"] == guest.backend(arch, launch["command"]) and data["clock"] == "CLOCK_MONOTONIC"
            and data["qemu"].startswith("QEMU emulator version "), f"{path}: wrong backend")
    for key in ("image_sha256", "fixture_sha256"):
        require(re.fullmatch("[0-9a-f]{64}", data[key]), f"{path}: invalid {key}")

    idle = data["idle"]
    ticks, hz, wall = idle["cpu_ticks"], idle["clk_tck"], idle["wall_ns"]
    require(ticks >= 0 and hz > 0 and wall > 2_900_000_000
            and idle["host_core_percent"] == ticks * 1e11 / (hz * wall), f"{path}: invalid idle")

    # Only the writable pflash, ESP and root layer paths vary between boots.
    command = launch["command"].copy()
    require(Path(command[0]).name == f"qemu-system-{arch}", f"{path}: wrong QEMU")
    require(command[command.index("-smp") + 1] == "1" and
            command[command.index("-m") + 1] == "2048" and
            command[command.index("-machine") + 1].split(",")[0] == ("q35" if arch == "x86_64" else "virt"),
            f"{path}: unexpected machine configuration")
    for prefix in ("if=pflash,format=raw,", "if=none,format=raw,readonly=on,id=esp,",
                   "if=none,format=raw,id=root,"):
        indices = [i for i, arg in enumerate(command) if arg.startswith(prefix + "file=")]
        require(len(indices) == 1, f"{path}: unexpected disks")
        command[indices[0]] = prefix + "file=<per-boot>"
    identity = {k: data[k] for k in ("backend", "clock", "qemu", "binary_sha256", "fixture_sha256")}
    identity.update(command=command, uefi=launch["uefi"], clk_tck=hz)
    source = dict(path=os.path.relpath(path, base), sha256=hashes, enosys=dict(missing),
                  checkpoints=stats)
    return data, identity, source


def distribution(values):
    return dict(median=median(values), min=min(values), max=max(values), boots=values)


def summarize(arch, boots, base, offsets=False, fragmented=False):
    """Consume (side, boot directory) pairs in actual launch order."""
    runs = {side: [] for side in SIDES}
    images = {}
    sources = []
    identity = None
    for side, path in boots:
        data, current, source = read_boot(arch, path, base, offsets, fragmented)
        require(side != "after" or not source["enosys"],
                f"{path}: candidate ENOSYS {source['enosys']}")
        if identity is None:
            identity = current
        require(current == identity, f"{path}: changed benchmark identity")
        image = data["image_sha256"]
        require(images.setdefault(side, image) == image, f"{path}: changed {side} image")
        runs[side].append(data)
        sources.append(dict(side=side, **source))
    require(len(runs["before"]) == len(runs["after"]) > 0, "unbalanced boots")

    workloads = {}
    for name, (count, size) in guest.cases_for(offsets, fragmented).items():
        row = dict(operations=count, bytes_per_op=size)
        for side, records in runs.items():
            samples = [r["results"][name] for r in records]
            row[side] = dict(ns_per_op=distribution([s["median_ns"] for s in samples]),
                             mib_s=distribution([s["mib_s"] for s in samples]) if size else None)
        row["speedup"] = row["before"]["ns_per_op"]["median"] / row["after"]["ns_per_op"]["median"]
        if size:
            row["throughput_ratio"] = row["after"]["mib_s"]["median"] / row["before"]["mib_s"]["median"]
        workloads[name] = row

    idle = {side: distribution([r["idle"]["host_core_percent"] for r in records])
            for side, records in runs.items()}
    return dict(identity=identity, image_sha256=images, boots=sources, workloads=workloads,
                geomean_speedup=geometric_mean(r["speedup"] for r in workloads.values()),
                sleep_3_host_core_percent=idle)


def analyze(before, after, arches=ARCHES, base=Path("."), offsets=False, fragmented=False):
    """Review two existing guest.py output roots without launching any guests."""
    return {arch: summarize(arch, [("before", Path(before) / arch), ("after", Path(after) / arch)],
                            base, offsets, fragmented) for arch in arches}


def compare(before, after, output, repetitions, arches, offsets=False, fragmented=False):
    require(repetitions > 0 and len(set(arches)) == len(arches), "invalid repetitions or arches")
    output = output.resolve()
    output.mkdir(mode=0o700, parents=True, exist_ok=False)
    images = dict(before=before.resolve(), after=after.resolve())
    expected = {side: digest(folder / "glenda.img") for side, folder in images.items()}
    reports = {}
    for arch in arches:
        binary = output / f"bench-{arch}"
        guest.compile_workload(arch, binary, offsets, fragmented)
        boots = []
        for i in range(repetitions):
            for side in (SIDES if i % 2 == 0 else reversed(SIDES)):
                path = output / arch / str(i + 1) / side
                print(f"{arch} round {i + 1}: {side}", flush=True)
                guest.run(arch, path, images[side], binary, offsets, fragmented)
                boots.append((side, path))
        report = summarize(arch, boots, output, offsets, fragmented)
        require(report["image_sha256"] == expected, f"{arch}: image changed between boots")
        reports[arch] = report
        print(f"{arch} geometric mean speedup {report['geomean_speedup']:.4f}x", flush=True)
    result = dict(repetitions=repetitions, arches=reports)
    (output / "comparison.json").write_text(json.dumps(result, indent=2, allow_nan=False) + "\n")
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("before", "after", "output"):
        parser.add_argument("--" + option, type=Path, required=True)
    parser.add_argument("--repetitions", type=int, default=3)
    guest.suite_options(parser)
    parser.add_argument("arches", nargs="+", choices=SUPPORTED)
    compare(**vars(parser.parse_args()))
