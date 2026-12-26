#!/usr/bin/env python3
"""Measure and independently replay native user IPC inside UEFI guests."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
from statistics import median
import subprocess as sp
import sys
import tempfile

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tests/boot"))
from media import USER_CALL, USER_SHORT, media_arches
from qemu_platform import check, firmware, firmware_paths, qemu_command

IMAGE = ROOT / "target/image/glenda-ipc-bench/release/universal"
# Keep the original media and rotation order for existing reports.
ARCHES = ("x86_64", "aarch64", "riscv64")
FOUR = (*ARCHES, "loongarch64")
MODES = ("short", "call", "call", "short")
HEADER = re.compile(r"GLENDA:IPC_BENCH hz=([1-9][0-9]*) warmup=16 samples=128 rounds=145")
ROW = re.compile(r"GLENDA:IPC_TICKS block=(\d+) mode=(short|call) row=(\d+) ticks=([0-9,]+)")
END = "GLENDA:IPC_END deliveries=584"


def digest(path):
    with path.open("rb") as src:
        return hashlib.file_digest(src, "sha256").hexdigest()


def encode(data):
    return json.dumps(data, sort_keys=True, indent=2).encode() + b"\n"


def quantiles(ns):
    ordered = sorted(ns)
    return {name: ordered[(len(ns) * percent - 1) // 100]
            for name, percent in (("p50", 50), ("p95", 95), ("p99", 99), ("max", 100))}


def parse(data):
    """A block records sixteen complete rows in native counter ticks."""
    lines = data.decode(errors="replace").splitlines()
    check(not any("GLENDA:FAIL" in s for s in lines), "guest failure")
    markers = ["GLENDA:ENTRY", "GLENDA:TIMER", "GLENDA:ISOLATION", USER_CALL, USER_SHORT,
               "GLENDA:USER_REPLY", END, "GLENDA:USER_CANCEL", "GLENDA:USER", "GLENDA:PASS"]
    check([s for s in lines if s in markers] == markers, "missing or repeated IPC check")
    lines = [s for s in lines if s.startswith("GLENDA:")]
    start = lines.index("GLENDA:USER_REPLY") + 1
    end = lines.index(END)
    records = lines[start:end]
    check(len(records) == 65, "bad IPC trace length")
    match = HEADER.fullmatch(records[0])
    check(match is not None, "benchmark metadata")
    hz = int(match[1])
    check(hz < 1 << 64, "invalid clock frequency")
    check(sum(s.startswith("GLENDA:IPC_") for s in lines) == 66,
          "extra IPC sample outside measurement")
    times = {"short": [], "call": []}
    for index, line in enumerate(records[1:]):
        block, row = divmod(index, 16)
        match = ROW.fullmatch(line)
        check(match and match.group(1, 2, 3) == (str(block), MODES[block], str(row)),
              "reordered or malformed sample")
        fields = match[4].split(",")
        check(len(fields) == 8 and all(s and s[0] != "0" and 0 < int(s) < 1 << 64 for s in fields),
              "invalid tick interval")
        ns = [int(t) * 1_000_000_000 // hz for t in fields]
        check(min(ns) > 0, "interval below report resolution")
        times[MODES[block]] += ns
    return dict(hz=hz, **{mode: quantiles(values) for mode, values in times.items()})


def targets(arches, only):
    check(arches in (ARCHES, FOUR), "unexpected disk ISA set")
    check(only is None or only in arches, "requested ISA missing from disk")
    return (only,) if only is not None else arches


def order(n, paired, arches=ARCHES):
    """Rotate ISA order, alternating candidate-first and baseline-first boots."""
    for i in range(n):
        for arch in arches[i % len(arches):] + arches[:i % len(arches)]:
            names = ("base", "trial") if paired else ("base",)
            for name in (names[::-1] if i % 2 else names):
                yield i, arch, name


def describe_image(directory, arches=ARCHES):
    check(set(media_arches(directory)) == set(arches), "wrong IPC disk ISA set")
    return dict(sha256=digest(directory / "glenda.img"),
                slices=json.loads((directory / "slices.json").read_bytes()))


def environment(arch):
    code, var = firmware_paths(arch)
    version = sp.check_output([*qemu_command(arch), "--version"], text=True).splitlines()[0]
    accel = os.getenv("GLENDA_X86_ACCEL", "tcg") if arch == "x86_64" else "tcg"
    return dict(emulator=version, accelerator=accel, code=digest(code), variables=digest(var))


def measure(out, images, boots, cpu, arches=ARCHES, only=None):
    selected = targets(arches, only)
    check(cpu in os.sched_getaffinity(0), "unavailable CPU")
    os.sched_setaffinity(0, {cpu})
    out.mkdir(parents=True, exist_ok=False)
    for name, source in images.items():
        dest = out / name
        dest.mkdir()
        for file in ("glenda.img", "slices.json"):
            sp.run(["cp", "--sparse=always", "--reflink=auto", source / file, dest / file], check=True)
        check(describe_image(source, arches) == describe_image(dest, arches), "image changed while copying")
    platforms = {arch: environment(arch) for arch in selected}
    paired = len(images) == 2
    if paired:
        check(digest(out / "base/glenda.img") != digest(out / "trial/glenda.img"), "duplicate image")
    meta = dict(boots=boots, cpu=cpu, paired=paired, platforms=platforms)
    if arches != ARCHES or only is not None:
        meta.update(media_arches=arches, only=only)
    (out / "environment.json").write_bytes(encode(meta))
    for i, arch, name in order(boots, paired, selected):
        folder = out / name
        log = folder / f"{arch}-{i}.serial"
        with tempfile.TemporaryDirectory() as td, log.open("xb") as raw:
            cmd = firmware(arch, folder / "glenda.img", Path(td), 1)
            result = sp.run(cmd, stdin=sp.DEVNULL, stdout=raw, stderr=sp.STDOUT, timeout=150)
        check(result.returncode == 0, f"QEMU failed, see {log}")
        sample = parse(log.read_bytes())
        print(arch, i, name, "p50 ns", sample["short"]["p50"], sample["call"]["p50"], flush=True)
    check(all(environment(arch) == platforms[arch] for arch in selected), "emulator or firmware changed")
    for name, source in images.items():
        check(describe_image(source, arches) == describe_image(out / name, arches), "image changed during run")


def summarize(records):
    return {mode: {field: median(row[mode][field] for row in records)
                   for field in ("p50", "p95", "p99", "max")} for mode in ("short", "call")}


def replay(out):
    meta = json.loads((out / "environment.json").read_bytes())
    n = meta["boots"]
    check(type(n) is int and 1 <= n <= 99 and type(meta["paired"]) is bool, "bad sample count")
    # Missing scope fields denote the original full three-ISA run.
    check(("media_arches" in meta) == ("only" in meta), "incomplete scope")
    arches = tuple(meta.get("media_arches", ARCHES))
    selected = targets(arches, meta.get("only"))
    check(set(meta["platforms"]) == set(selected), "platform metadata")
    if "loongarch64" in selected:
        check(meta["platforms"]["loongarch64"]["accelerator"] == "tcg", "LoongArch64 requires TCG")
    groups = {}
    disks = {}
    for name in (("base", "trial") if meta["paired"] else ("base",)):
        folder = out / name
        disks[name] = describe_image(folder, arches)
        check({p.name for p in folder.glob("*.serial")} ==
              {f"{a}-{i}.serial" for a in selected for i in range(n)}, "unexpected log set")
    if meta["paired"]:
        check(disks["base"]["sha256"] != disks["trial"]["sha256"], "duplicate image")
        for arch in arches:
            check(disks["base"]["slices"][arch]["loader_sha256"] ==
                  disks["trial"]["slices"][arch]["loader_sha256"], "changed loader")
    for i, arch, name in order(n, meta["paired"], selected):
        log = out / name / f"{arch}-{i}.serial"
        parsed = parse(log.read_bytes())
        groups.setdefault(arch, {}).setdefault(name, []).append(dict(**parsed, serial=digest(log)))
    results = {}
    for arch, runs in groups.items():
        values = {name: summarize(rows) for name, rows in runs.items()}
        result = dict(median_ns=values, runs=runs)
        if meta["paired"]:
            change = {}
            for mode in ("short", "call"):
                ratios = [100 * (b[mode]["p50"] / a[mode]["p50"] - 1)
                          for a, b in zip(runs["base"], runs["trial"], strict=True)]
                change[mode] = dict(median_percent=round(median(ratios), 3),
                                    faster=sum(r < 0 for r in ratios))
            result["paired_p50_change"] = change
        results[arch] = result
    return dict(version=1, vcpus=1, per_boot_per_mode=256, images=disks, environment=meta,
                results=results)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    run = commands.add_parser("run")
    run.add_argument("output", type=Path)
    run.add_argument("--cpu", type=int, required=True)
    run.add_argument("--boots", type=int, choices=range(1, 100), default=7, metavar="1..99")
    run.add_argument("--image", type=Path, default=IMAGE)
    run.add_argument("--compare", type=Path)
    run.add_argument("--loongarch64", action="store_true", help="require four-ISA IPC media")
    run.add_argument("--only", choices=FOUR, help="measure only this ISA on the selected media")
    verify = commands.add_parser("replay")
    verify.add_argument("output", type=Path)
    verify.add_argument("--sha256", required=True)
    args = parser.parse_args()
    dest = args.output.resolve()
    report = dest / "report.json"
    if args.action == "run":
        images = {"base": args.image}
        if args.compare:
            images["trial"] = args.compare
        measure(dest, images, args.boots, args.cpu, FOUR if args.loongarch64 else ARCHES, args.only)
        report.write_bytes(encode(replay(dest)))
    else:
        check(digest(report) == args.sha256, "wrong reference report")
        check(report.read_bytes() == encode(replay(dest)), "report replay mismatch")
    print(digest(report), report)


if __name__ == "__main__":
    os.umask(0o077)
    main()
