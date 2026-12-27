#!/usr/bin/env python3
"""Run and replay the same Linux pthread workload at four AMD64 TCG CPU counts."""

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
from media import check_amd64_aps, check_remote_calls  # noqa: E402

COUNTS = (1, 2, 4, 8)
BASE = HERE.parents[1] / "target/alpine/x86_64"


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def build(sysroot, app):
    lib = sysroot / "usr/lib"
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
            HERE / "threads.c",
            lib / "libc.a",
            "-lgcc",
            lib / "crtn.o",
            "-o",
            app,
        ],
        check=True,
    )


def launch(image, root, app, cpus, log):
    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        layer = tmp / "run.ext4"
        shutil.copyfile(root, layer)
        result = sp.check_output(["debugfs", "-w", "-R", f"write {app} /threads", layer])
        check(b"Allocated inode:" in result, "failed to install test executable")
        read = sp.check_output(["debugfs", "-R", "cat /threads", layer])
        check(read == app.read_bytes(), "test executable readback mismatch")
        args = (
            firmware("x86_64", image, tmp, cpus)
            + devices("x86_64", layer)
            + kernel_args("init=/threads glenda.log=audit", verbose=True)
        )
        check(args[args.index("-accel") + 1] == "tcg", "TCG is required for this comparison")
        with log.open("xb") as f:
            sp.run(args, stdin=sp.DEVNULL, stdout=f, stderr=sp.STDOUT, timeout=150, check=True)


def parse(log, cpus):
    lines = log.read_text(errors="replace").splitlines()
    check_amd64_aps(lines, cpus, log)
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
        "GLENDA:USER_PEER ",
        "GLENDA:USER_GROUP ",
        "GLENDA:USER_SMP ",
        "SMP_THREADS ",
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
    rows = []
    check(meta["rounds"] > 0, "empty report")
    for n in range(meta["rounds"]):
        for count in COUNTS:
            rows.append(dict(round=n, **parse(directory / f"round-{n}-{count}.log", count)))
    medians = {
        n: statistics.median(r["elapsed_ns"] for r in rows if r["cpus"] == n) for n in COUNTS
    }
    return dict(
        inputs=meta,
        parameters=dict(
            arch="x86_64",
            machine="q35",
            accel="tcg",
            cpu="max",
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
    parser.add_argument("--image", type=Path)
    parser.add_argument("--root", type=Path, default=BASE / "base.ext4")
    parser.add_argument("--sysroot", type=Path, default=BASE / "probe-sysroot")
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
    check(args.root.is_file() and args.image.is_file(), "regular image files required")
    args.report.mkdir(parents=True)
    with tempfile.TemporaryDirectory() as td:
        app = Path(td) / "threads"
        build(args.sysroot, app)
        meta = dict(
            rounds=args.rounds,
            root=digest(args.root),
            image=digest(args.image),
            app=digest(app),
            source=digest(HERE / "threads.c"),
            qemu=sp.check_output([*qemu_command("x86_64"), "--version"], text=True).splitlines()[0],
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
                launch(args.image, args.root, app, cpus, log)
                print(n, cpus, parse(log, cpus)["elapsed_ns"], flush=True)
    summary = json.dumps(report(args.report), indent=2) + "\n"
    (args.report / "summary.json").write_text(summary)


if __name__ == "__main__":
    main()
