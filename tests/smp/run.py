#!/usr/bin/env python3
"""Run and replay the same Linux pthread workload at four TCG CPU counts."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import statistics
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "boot"))
from qemu_platform import check, devices, firmware, kernel_args, qemu_command  # noqa: E402
from media import check_amd64_aps, check_loongarch_aps, check_remote_calls  # noqa: E402

COUNTS = (1, 2, 4, 8)
BASE = HERE.parents[1] / "target/alpine"
MACHINES = {
    "x86_64": ("q35", "max"),
    "aarch64": ("virt,acpi=off,gic-version=3", "cortex-a72"),
    "riscv64": ("virt,acpi=off", "rv64"),
    "loongarch64": ("virt,acpi=on", "la464"),
}


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def build(sysroot, app, arch="x86_64", source=HERE / "threads.c"):
    lib = sysroot / "usr/lib"
    if arch != "x86_64":
        flags = ["-mno-outline-atomics"] if arch == "aarch64" else []
        sp.run(
            [
                "clang",
                f"--target={arch}-linux-musl",
                f"--sysroot={sysroot}",
                "-fuse-ld=lld",
                "-O2",
                "-static",
                "-nostdlib",
                *flags,
                lib / "crt1.o",
                lib / "crti.o",
                source,
                lib / "libc.a",
                lib / "crtn.o",
                "-o",
                app,
            ],
            check=True,
        )
        return
    inc = sp.check_output(["gcc", "-print-file-name=include"], text=True).strip()
    sp.run(
        [
            "gcc",
            "-static",
            "-no-pie",
            "-O2",
            "-nostdinc",
            "-nostdlib",
            "-idirafter",
            inc,
            "-isystem",
            sysroot / "usr/include",
            lib / "crt1.o",
            lib / "crti.o",
            source,
            lib / "libc.a",
            "-lgcc",
            lib / "crtn.o",
            "-o",
            app,
        ],
        check=True,
    )


def launch(image, root, app, cpus, log, arch="x86_64"):
    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        layer = tmp / "run.ext4"
        shutil.copyfile(root, layer)
        result = sp.check_output(["debugfs", "-w", "-R", f"write {app} /threads", layer])
        check(b"Allocated inode:" in result, "failed to install test executable")
        read = sp.check_output(["debugfs", "-R", "cat /threads", layer])
        check(read == app.read_bytes(), "test executable readback mismatch")
        args = (
            firmware(arch, image, tmp, cpus)
            + devices(arch, layer)
            + kernel_args("init=/threads glenda.log=audit", verbose=True)
        )
        if "-accel" not in args:
            args += ["-accel", "tcg"]
        check(args[args.index("-accel") + 1] == "tcg", "TCG is required for this comparison")
        with log.open("xb") as f:
            sp.run(args, stdin=sp.DEVNULL, stdout=f, stderr=sp.STDOUT, timeout=150, check=True)


def parse(log, cpus, arch="x86_64", remap=False):
    lines = log.read_text(errors="replace").splitlines()
    if arch == "x86_64":
        check_amd64_aps(lines, cpus, log)
    else:
        check(
            len(
                [
                    line
                    for line in lines
                    if line.startswith("root=") and line.endswith(f" cpus={cpus}")
                ]
            )
            == 1,
            "incorrect CPU count",
        )
        online = [line for line in lines if line.startswith("online=")]
        check(len(online) == int(cpus > 1), "bad online count")
        if online:
            boot = re.fullmatch(rf"online={cpus} boot_hwid=(\d+)", online[0])
            check(
                boot and int(boot[1]) < (cpus if arch == "riscv64" else 1), "unexpected online set"
            )
    if arch == "loongarch64":
        check_loongarch_aps(lines, cpus)
        parked = [line for line in lines if line.startswith("GLENDA:AP_PARK ")]
        expected = [f"GLENDA:AP_PARK peers={cpus - 1}"] if cpus > 1 else []
        check(parked == expected, "AP retirement mismatch")
        if parked:
            check(
                "GLENDA:FLUSH status=0" in lines
                and lines.index(f"online={cpus} boot_hwid=0") < lines.index(parked[0])
                < lines.index("GLENDA:FLUSH status=0"),
                "unexpected AP retirement order",
            )
    check_remote_calls(lines, cpus, log)
    check(
        lines.count("GLENDA:ENVIRONMENT_REAPED") == 1
        and lines.count("GLENDA:FLUSH status=0") == 1
        and not any(
            "GLENDA:FAIL" in line or "GLENDA:EXCEPTION" in line or "GLENDA:FAULT " in line
            for line in lines
        ),
        f"invalid guest shutdown {log}",
    )

    def entries(tag, fields):
        form = " ".join(
            key + "=(0x[0-9a-f]+)" if key == "root" else key + "=([0-9]+)" for key in fields.split()
        )
        for line in lines:
            if line.startswith(tag + " "):
                match = re.fullmatch(tag + " " + form, line)
                check(match, f"malformed {tag} in {log}")
                yield dict(zip(fields.split(), [int(x, 0) for x in match.groups()]))

    if remap:
        (work,) = entries("SMP_REMAP", "workers generations samples")
        check(work == dict(workers=8, generations=8, samples=120000), "wrong remap iteration count")
    else:
        (work,) = entries("SMP_THREADS", "workers visits sum elapsed_ns")
        check(
            (work["workers"], work["visits"], work["sum"]) == (8, 384, 207360028)
            and work["elapsed_ns"] > 0,
            "pthread mismatch",
        )
    (row,) = entries("GLENDA:USER_SMP", "batches completed timers peak overlap_ns peer_ns join_ns")
    peers = list(entries("GLENDA:USER_PEER", "batch cpu slot tid start end"))
    groups = list(entries("GLENDA:USER_GROUP", "batch width slot tid root start end"))
    aps = {int(line.split()[1].split("=")[1]) for line in lines if line.startswith("GLENDA:AP ")}
    if arch != "x86_64":
        aps = set(range(1, cpus))
    peak = 1
    for group in groups:
        cohort = [p for p in peers if p["batch"] == group["batch"]]
        check(
            len(cohort) + 1 == group["width"]
            and peak < group["width"] <= cpus
            and group["batch"] < row["batches"],
            "bad parallel group",
        )
        peak = group["width"]
        check(
            group["root"] > 0
            and group["root"] % 4096 == 0
            and len({p["cpu"] for p in cohort} & aps) == peak - 1,
            "bad CPU or user root",
        )
        for p in cohort:
            peers.remove(p)
        cohort.append(group)
        for key in ["slot", "tid"]:
            check(len({p[key] for p in cohort if p[key] > 0}) == peak, "duplicate thread")
        check(
            max(p["start"] for p in cohort) < min(p["end"] for p in cohort),
            "missing common execution interval",
        )
    check(not peers and peak == row["peak"] == cpus, "missing or unmatched CPU execution")
    if cpus == 1:
        check(not any(v for k, v in row.items() if k != "peak"), "single CPU claimed peer work")
    else:
        check(
            0 < row["timers"] <= row["completed"]
            and 0 < row["overlap_ns"] <= row["peer_ns"]
            and 0 < row["batches"] <= row["completed"] <= row["batches"] * (cpus - 1),
            "invalid CPU accounting",
        )
    markers = (
        "GLENDA:AP ",
        "GLENDA:AP_RETIRED ",
        "GLENDA:AP_PARK ",
        "GLENDA:USER_PEER ",
        "GLENDA:USER_GROUP ",
        "GLENDA:USER_SMP ",
        "SMP_THREADS ",
        "SMP_REMAP ",
        "GLENDA:FLUSH ",
        "GLENDA:ENVIRONMENT_REAPED",
    )
    return dict(
        **work,
        **row,
        cpus=cpus,
        log_sha256=digest(log),
        evidence=[line for line in lines if line.startswith(markers)],
    )


def report(directory):
    meta = json.loads((directory / "inputs.json").read_text())
    arch = meta.get("arch", "x86_64")
    machine, cpu = MACHINES[arch]
    rows = []
    check(meta["rounds"] > 0, "empty report")
    for n in range(meta["rounds"]):
        for count in COUNTS:
            rows.append(dict(round=n, **parse(directory / f"round-{n}-{count}.log", count, arch)))
    medians = {
        n: statistics.median(r["elapsed_ns"] for r in rows if r["cpus"] == n) for n in COUNTS
    }
    return dict(
        inputs=meta,
        parameters=dict(
            arch=arch,
            machine=machine,
            accel="tcg",
            cpu=cpu,
            memory_mib=2048,
            cpus=COUNTS,
            command_line="init=/threads glenda.log=audit -v",
            clock="CLOCK_MONOTONIC",
            workers=8,
            workload="pthread_create through pthread_join",
            unit="ns",
        ),
        runs=rows,
        median_ns=medians,
        speedup={n: medians[1] / medians[n] for n in COUNTS},
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=MACHINES, default="x86_64")
    parser.add_argument("--image", type=Path)
    parser.add_argument("--root", type=Path)
    parser.add_argument("--sysroot", type=Path)
    parser.add_argument("--report", type=Path)
    parser.add_argument("--replay", type=Path)
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--min-memory-gib", type=int, default=0)
    args = parser.parse_args()
    if args.replay:
        print(json.dumps(report(args.replay), indent=2))
        return
    if not args.image or not args.report or args.rounds < 1:
        parser.error("provide --image and --report with a positive --rounds")
    args.root = args.root or BASE / args.arch / "base.ext4"
    args.sysroot = args.sysroot or BASE / args.arch / "probe-sysroot"
    check(args.root.is_file() and args.image.is_file(), "regular image files required")
    args.report.mkdir(parents=True)
    with tempfile.TemporaryDirectory() as td:
        app = Path(td) / "threads"
        build(args.sysroot, app, args.arch)
        meta = dict(
            arch=args.arch,
            rounds=args.rounds,
            root=digest(args.root),
            image=digest(args.image),
            app=digest(app),
            source=digest(HERE / "threads.c"),
            qemu=sp.check_output([*qemu_command(args.arch), "--version"], text=True).splitlines()[
                0
            ],
        )
        (args.report / "inputs.json").write_text(json.dumps(meta, indent=2) + "\n")
        for n in range(args.rounds):
            for cpus in COUNTS:
                while (
                    args.min_memory_gib
                    and int(
                        re.search(r"MemAvailable:\s+(\d+)", Path("/proc/meminfo").read_text())[1]
                    )
                    <= args.min_memory_gib << 20
                ):
                    time.sleep(5)
                log = args.report / f"round-{n}-{cpus}.log"
                launch(args.image, args.root, app, cpus, log, args.arch)
                print(n, cpus, parse(log, cpus, args.arch)["elapsed_ns"], flush=True)
    summary = json.dumps(report(args.report), indent=2) + "\n"
    (args.report / "summary.json").write_text(summary)


if __name__ == "__main__":
    main()
