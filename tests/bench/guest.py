#!/usr/bin/env python3
"""Measure real Linux service paths on the same UEFI/FatELF Glenda disk."""

import argparse
from collections import defaultdict
import json
import os
from pathlib import Path
import re
import shutil
import statistics
import subprocess as sp
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
sys.dont_write_bytecode = True
sys.path.insert(0, str(ROOT / "tests/alpine"))
from console import Guest, TARGET, IMAGE, copy_layer, require, digest  # noqa: E402

from media import qemu_command  # noqa: E402

ARCHES = ("aarch64", "riscv64", "x86_64", "loongarch64")
BACKEND = "QEMU TCG virt 1 vCPU 2048 MiB"


def backend(arch, command):
    if arch == "loongarch64":
        require(command.count("-cpu") == 1 and command[command.index("-cpu")+1] == "la464"
                and command.count("-accel") <= 1 and "-enable-kvm" not in command
                and not any("accel=" in arg for arg in command if arg.startswith("virt,")),
                "unexpected LoongArch CPU or accelerator")
    if arch != "x86_64":
        require("-accel" not in command or command[command.index("-accel")+1] == "tcg",
                "unexpected virt accelerator")
        return BACKEND
    require(command.count("-accel") == 1, "AMD64 requires an explicit accelerator")
    accel = command[command.index("-accel")+1]
    require(accel in ("tcg", "kvm"), "unexpected AMD64 accelerator")
    return f"QEMU {accel.upper()} q35 1 vCPU 2048 MiB"


# Expected (operations per trial, payload bytes per operation) in workload.c.
CASES = {
    "getpid": (3000, 0),
    "fstat": (300, 0),
    "stat_symlink": (120, 0),
    "pipe_4k": (180, 4096),
    "poll_ready": (300, 0),
    "pread_64k": (128, 65536),
    "pwrite_64k": (128, 65536),
    "mmap_touch_64k": (80, 65536),
    "fork_cow_wait": (24, 0),
    "fork_exec_wait": (8, 0),
    "udp_local_1k": (100, 1024),
    "tcp_local_512x2": (80, 1024),
    "fdatasync_4k": (6, 4096),
}
OFFSETS = {f"{op}_off{i}": (64, 65536) for op in ("pread", "pwrite") for i in range(8)}
FRAGMENTED = {"pread_contiguous_64k": (128, 65536), "pread_fragmented_64k": (128, 65536)}


def suite_options(parser):
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--offsets", action="store_true", help="measure 64 KiB I/O at offsets 0–7")
    group.add_argument("--fragmented", action="store_true", help="compare single and 16-extent 64 KiB reads")


def cases_for(offsets, fragmented):
    require(not (offsets and fragmented), "conflicting benchmark suites")
    return FRAGMENTED if fragmented else OFFSETS if offsets else CASES


def verify_layout(layout, layer_sha):
    """Recheck the stopped layer's debugfs dump_extents -l output."""
    require(layout["layer"] == layer_sha and re.fullmatch("[0-9a-f]{64}", layer_sha),
            "different stopped layer")
    blocks = set()
    for name, depth, count, length in (("contiguous", 0, 1, 16), ("fragmented", 1, 16, 1)):
        lines = layout[name].splitlines()
        require(len(lines) == count + 1 and lines[0].split() ==
                ["Level", "Entries", "Logical", "Physical", "Length", "Flags"], "wrong extent count")
        next_block = None
        for i, line in enumerate(lines[1:]):
            row = re.fullmatch(r"\s*(\d+)/\s*(\d+)\s+(\d+)/\s*(\d+)\s+(\d+)\s*-\s*(\d+)"
                               r"\s+(\d+)\s*-\s*(\d+)\s+(\d+)\s*", line)
            require(row, "invalid or unwritten extent")
            level, max_depth, index, total, lo, hi, first, last, size = map(int, row.groups())
            require((level, max_depth, index, total, lo, hi, size) ==
                    (depth, depth, i + 1, count, i * length, (i + 1) * length - 1, length)
                    and first > 0 and last == first + length - 1 and first != next_block
                    and blocks.isdisjoint(range(first, last + 1)), "unexpected extent mapping")
            blocks.update(range(first, last + 1))
            next_block = last + 1


def inspect_layout(layer, stopped_sha):
    layout = {"layer": digest(layer)}
    for name in ("contiguous", "fragmented"):
        layout[name] = sp.check_output(["debugfs", "-R", f"dump_extents -l /var/tmp/glenda-{name}", layer],
                                       text=True, env=dict(os.environ, LC_ALL="C"))
    verify_layout(layout, stopped_sha)
    return layout


def compile_workload(arch, out, offsets=False, fragmented=False):
    root = TARGET / "alpine" / arch / "probe-sysroot"
    lib = root / "usr/lib"
    require((lib / "libc.so").is_file(), f"run tests/alpine/probe/build.py {arch} first")
    src = ROOT / "tests/bench" / ("fragmented.c" if fragmented else "offsets.c" if offsets else "workload.c")
    sp.run([
        "clang", f"--target={arch}-linux-musl", f"--sysroot={root}", "-fuse-ld=lld",
        "-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-fPIE", "-pie",
        "-nostartfiles", "-nodefaultlibs", "-Wl,-z,now,-z,relro,-z,noexecstack",
        f"-Wl,--dynamic-linker=/lib/ld-musl-{arch}.so.1", lib / "Scrt1.o", lib / "crti.o",
        src, lib / "libc.so", lib / "crtn.o", "-o", out,
    ], check=True)
    audit = sp.check_output(["llvm-readelf", "-hld", out])
    require(b"DYN" in audit and audit.count(b"(NEEDED)") == 1 and
            f"/lib/ld-musl-{arch}.so.1".encode() in audit, "expected Alpine dynamic ELF")


def idle_load(guest):
    """One TCG vCPU plus emulator device threads, including shell launch/wakeup."""
    stat = Path("/proc") / str(guest.proc.pid) / "stat"

    def ticks():
        fields = stat.read_text().rsplit(") ", 1)[1].split()
        return int(fields[11]) + int(fields[12])

    start = time.monotonic_ns()
    before = ticks()
    guest.command("sleep 3", timeout=15)
    used = ticks() - before
    elapsed = time.monotonic_ns() - start
    require(elapsed > 2_900_000_000, "guest timer returned too early")
    hz = os.sysconf("SC_CLK_TCK")
    return dict(cpu_ticks=used, clk_tck=hz, wall_ns=elapsed,
                host_core_percent=used * 1e11 / (hz * elapsed))


def parse_results(console, offsets=False, fragmented=False):
    cases = cases_for(offsets, fragmented)
    rows = defaultdict(list)
    require(console.count("GLENDA_BENCH_DONE") == 1, "incomplete run")
    for line in console.splitlines():
        if line.startswith("GLENDA_BENCH "):
            match = re.fullmatch(r"GLENDA_BENCH (\w+) (\d+) (\d+) (\d+) (\d+)", line)
            require(match, f"invalid sample: {line}")
            rows[match[1]].append(list(map(int, match.groups()[1:])))
    require(rows.keys() == cases.keys(), "wrong set of microbenchmarks")
    results = {}
    for name, items in rows.items():
        count, size = cases[name]
        require([i[0] for i in items] == list(range(5)), f"{name}: bad trial sequence")
        require(all((n, b) == (count, size) and t > 0 for _, n, b, t in items),
                f"{name}: invalid samples")
        values = [t / count for _, _, _, t in items]
        ns = statistics.median(values)
        results[name] = dict(samples=items, median_ns=ns, min_ns=min(values), max_ns=max(values),
                             mib_s=size * 1e9 / ns / 2**20 if size else None)
    return results


def checkpoints(serial, offsets=False, fragmented=False):
    """Measure the explicit checkpoints, including setup and shutdown."""
    lines = [line for line in serial.splitlines() if line.startswith("GLENDA:SYNC_STATS")]
    if not lines:  # Archived kernels predate the device timers.
        require(not (offsets or fragmented), "missing checkpoint timers")
        return None
    match = re.fullmatch(r"GLENDA:SYNC_STATS count=(\d+) barriers=(\d+) total_ns=(\d+) "
                         r"read_ns=(\d+) write_ns=(\d+) flush_ns=(\d+)", lines[0])
    require(len(lines) == 1 and match, "invalid checkpoint timers")
    count, barriers, total, read, write, flush = map(int, match.groups())
    # All suites sync after allocation and at shutdown. Only the original
    # suite also syncs once at warm-up and during each timed fdatasync.
    expected = 2 if offsets or fragmented else 3 + 5 * CASES["fdatasync_4k"][0]
    require(count == expected == serial.count("GLENDA:FLUSH status=0")
            and count == serial.count("GLENDA:COMMIT seq="), "missing benchmark checkpoint")
    require(count * 5 + 1 <= barriers <= count * 6 and
            total >= read + write + flush and min(read, write, flush) > 0,
            "inconsistent driver or barrier counters")
    return dict(count=count, barriers=barriers, total_ns=total, read_ns=read,
                write_ns=write, flush_ns=flush, flush_percent=100 * flush / total)


def run(arch, output, image, workload=None, offsets=False, fragmented=False):
    output = output.resolve()
    output.mkdir(mode=0o700, parents=True, exist_ok=False)
    base = TARGET / "alpine" / arch
    info = json.loads((base / "system/manifest.json").read_text())
    require(info["initial_sha256"] == digest(base / "system.ext4"), "wrong fixture")
    binary = output / "bench"
    if workload is None:
        compile_workload(arch, binary, offsets, fragmented)
    else:
        shutil.copy(workload, binary)
    with tempfile.TemporaryDirectory(dir=output) as td:
        layer = Path(td) / "bench.ext4"
        copy_layer(base / "system.ext4", layer)
        sp.run(["debugfs", "-w", "-f", "-", layer],
               input=b"write bench /bench\nset_inode_field /bench mode 0100755\n",
               check=True, cwd=output, stdout=sp.DEVNULL, stderr=sp.DEVNULL)
        with Guest(arch, output / "run", layer, image) as guest:
            guest.expect("/ # ")
            _, console = guest.command("/bench", timeout=300)
            results = parse_results(console, offsets, fragmented)
            idle = idle_load(guest)
            guest.send("exit 0")
            guest.finish()
        sp.run(["e2fsck", "-fn", layer], check=True, stdout=sp.DEVNULL)
        if fragmented:
            stopped = json.loads((output / "run/result.json").read_bytes())
            layout = inspect_layout(layer, stopped["layer"])
    for name, row in results.items():
        print(arch, name, f"{row['median_ns']/1000:.3f} us/op",
              f"{row['mib_s']:.2f} MiB/s" if row["mib_s"] else "", flush=True)
    launch = json.loads((output / "run/launch.json").read_text())
    version = sp.check_output([*qemu_command(arch), "--version"], text=True).splitlines()[0]
    summary = dict(arch=arch, backend=backend(arch, launch["command"]), clock="CLOCK_MONOTONIC", qemu=version,
                   binary_sha256=digest(binary), image_sha256=digest(image / "glenda.img"),
                   fixture_sha256=info["initial_sha256"], results=results, idle=idle,
                   checkpoints=checkpoints(guest.serial.decode(errors="replace"), offsets, fragmented))
    if fragmented:
        summary["layout"] = layout
    require(launch["image"] == summary["image_sha256"], "image changed during benchmark")
    print(arch, "sleep 3", f"{idle['host_core_percent']:.2f}% host CPU", flush=True)
    (output / "bench.json").write_text(json.dumps(summary, indent=2) + "\n")
    return summary


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--image", type=Path, default=IMAGE)
    parser.add_argument("--output", type=Path, required=True)
    suite_options(parser)
    parser.add_argument("arches", nargs="+", choices=ARCHES)
    args = parser.parse_args()
    for arch in args.arches:
        run(arch, args.output / arch, args.image.resolve(), offsets=args.offsets, fragmented=args.fragmented)
