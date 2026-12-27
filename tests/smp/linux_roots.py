#!/usr/bin/env python3
"""Four-way Linux pthread overlap and default IRQ teardown on Alpine and Debian."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from run import BASE, MACHINES, build, check, devices, digest, firmware, kernel_args, parse  # noqa: E402
import linux_glibc  # noqa: E402
from receipts import default_refill, drain, refill  # noqa: E402
from qemu_platform import firmware_paths  # noqa: E402
sys.path.insert(0, str(Path(__file__).resolve().parents[1]/"alpine"))
from console import copy_layer  # noqa: E402

SOURCE = Path(__file__).with_name("threads.c")
LABEL = dict(x86_64="apic", aarch64="mpidr", riscv64="hart", loongarch64="cpuid")
ROOTS = ("alpine", "debian")
OPTIONS = "init=/threads glenda.log=audit"


def fixture(base, arch, distro):
    here = base/arch
    alpine = distro == "alpine"
    disk = here/("base.ext4" if alpine else "system.ext4")
    info = json.loads((here/("manifest.json" if alpine else "system/manifest.json")).read_text())
    sha = digest(disk)
    check(info["arch"] == arch and info["base_sha256" if alpine else "initial_sha256"] == sha
          and (alpine or (info["distribution"] == "Debian" and info["stage"] == "configured")),
          f"wrong {distro} fixture for {arch}")
    size = disk.stat().st_size
    check(size in (256 << 20, 512 << 20), "expected a 256 or 512 MiB disk")
    return disk, dict(version=info["version"], disk=sha, size=size)


def inspect_io(lines, arch, size):
    def one(tag, pattern):
        matches = [(i, s) for i, s in enumerate(lines) if s.startswith("GLENDA:"+tag+" ")]
        check(len(matches) == 1, "expected one "+tag)
        i, line = matches[0]
        match = re.fullmatch("GLENDA:"+tag+" "+pattern, line)
        check(match, "wrong "+tag)
        return i, *map(int, match.groups())

    policy, = one("IO_POLICY", "request=auto mode=async cpus=4 journal=1 writeback=1 refill=1")
    device, = one("ROOT_DEVICE", f"bytes={size}")
    root, = one("ROOT_READ", rf"bytes={size} ticks=\d+ hz=\d+ chains={size >> 22} kicks={size >> 22} batch=1")
    journal, = one("JOURNAL", "status=0")
    mount, = one("MOUNT", "root=2")
    work, = (i for i, s in enumerate(lines) if s.startswith("SMP_THREADS "))
    exit_at, = one("TRACE t=1 a=1003", r"b=0x1 c=0x0 d=0x[0-9a-f]+")
    retired, = one("CPU_RETIRED", "count=4")
    owner, = one("IO_OWNER", "ticket=1 origin=256 executor=0 target=0")
    receipt, vectors, waits = one("IO_RECEIPT", r"ticket=1 cpu=0 op=6 offset=0 bytes=0 vectors=(\d+) waits=(\d+)")
    flush, = one("FLUSH", "status=0")
    sync, = one("SYNC_STATS", r"count=1 barriers=1 total_ns=\d+ read_ns=0 write_ns=0 flush_ns=\d+")
    closed, pages = one("IO_RETIRED", rf"tickets=1 reads=0 writes=0 flushes=1 vectors={vectors} "
                        rf"waits={waits} failed=0 zeroed=(\d+)")
    check(policy < device < root < journal < mount < work < exit_at < retired < owner < receipt < flush
          < sync < closed < lines.index("GLENDA:ENVIRONMENT_REAPED"), "wrong lifecycle")
    lanes = [s for s in lines if s.startswith("GLENDA:IO_CPU ")]
    check(len(lanes) == 4 and vectors > 0 and pages > 0 and not pages % 4096
          and sum(s.startswith("GLENDA:IO_") for s in lines) == 8
          and not any(s.startswith(("GLENDA:STOP_FAILED", "GLENDA:BLOCK_ERROR", "GLENDA:ROOT_IRQ",
                                    "GLENDA:COMMIT ")) for s in lines), "unexpected I/O or fallback")
    physical = []
    for i, line in enumerate(lanes):
        lane = re.fullmatch(rf"GLENDA:IO_CPU cpu={i} {LABEL[arch]}=(\d+) serviced={int(i == 0)}", line)
        check(lane and sync < lines.index(line) < closed, "wrong CPU receipt")
        physical.append(int(lane[1]))
    check(sorted(physical) == list(range(4)), "wrong hardware CPU set")
    return dict(mode="async", tickets=1, vectors=vectors, waits=waits, zeroed=pages)


def inspect(out, arch, distro, stem, size, glibc=None):
    log, fsck = out/(stem+".log"), out/(stem+".fsck")
    lines = log.read_text(errors="replace").splitlines()
    row = parse(log, 4, arch)
    row.pop("evidence")
    markers = [s for s in lines if s.startswith("SMP_GLIBC")]
    if glibc is not None:
        check(distro == "debian" and glibc["sources"] == linux_glibc.sources()
              and markers == ["SMP_GLIBC version="+glibc["version"]]
              and lines.index(markers[0]) < next(i for i, s in enumerate(lines) if s.startswith("SMP_THREADS ")),
              "wrong dynamic runtime")
        row["glibc"] = glibc["version"]
    else:
        check(not markers, "unexpected glibc run")
    row["io"] = inspect_io(lines, arch, size)
    row["drain"] = drain(lines, set(range(4)), 2, 4)
    services = sum(c["services"] for c in row["cpu_work"])
    row["refill"] = refill(lines, default_refill(lines, 4), services)
    checks = fsck.read_text().splitlines()
    label = "alp" if distro == "alpine" else "deb"
    check(len(checks) == 7 and checks[0].startswith("e2fsck ") and
          all(checks[i].startswith(f"Pass {i}: ") for i in range(1, 6))
          and re.fullmatch(rf"{label}-{arch}: \d+/\d+ files \([0-9.]+% non-contiguous\), \d+/\d+ blocks", checks[6]),
          "incomplete filesystem verification")
    return dict(name=stem, arch=arch, distro=distro, fsck=digest(fsck), **row)


def jobs(meta):
    arches, distros, rounds = meta["arches"], meta["distros"], meta["rounds"]
    check(type(rounds) is int and rounds > 0 and meta["options"] == OPTIONS
          and meta["source"] == digest(SOURCE), "wrong workload")
    for chosen, allowed in ((arches, MACHINES), (distros, ROOTS)):
        check(chosen and set(chosen) <= set(allowed) and len(chosen) == len(set(chosen)), "bad matrix")
    if "glibc" in meta:
        check(meta["glibc"] is True and distros == ["debian"], "invalid dynamic matrix")
    for r in range(rounds):
        for arch in arches:
            for distro in distros:
                yield arch, distro, f"{arch}-{distro}-{r}"


def replay(out):
    meta = json.loads((out/"inputs.json").read_text())
    schedule = list(jobs(meta))
    check({f.name for f in out.glob("*.log")} == {s+".log" for _, _, s in schedule}
          and {f.name for f in out.glob("*.fsck")} == {s+".fsck" for _, _, s in schedule},
          "wrong evidence set")
    rows = []
    for arch, distro, stem in schedule:
        item = meta["platforms"][arch]
        check(digest(out/arch) == item["app"], "changed executable")
        check(("glibc" in item) == ("glibc" in meta), "wrong linkage")
        rows.append(inspect(out, arch, distro, stem, item[distro]["size"], item.get("glibc")))
    check(len({r["log_sha256"] for r in rows}) == len(rows), "duplicate boot")
    return json.dumps(dict(inputs=meta, runs=rows), indent=2)+"\n"


def launch(out, arch, stem, image, disk):
    with tempfile.TemporaryDirectory() as tmp:
        td = Path(tmp)
        layer = td/"layer.ext4"
        copy_layer(disk, layer)
        app = out/arch
        result = sp.check_output(["debugfs", "-w", "-R", f'write "{app.resolve()}" /threads', layer])
        check(b"Allocated inode:" in result and sp.check_output(
            ["debugfs", "-R", "cat /threads", layer]) == app.read_bytes(), "probe installation")
        cmd = firmware(arch, image.resolve(), td, 4)
        if "-accel" not in cmd:
            cmd += ["-accel", "tcg"]
        check(cmd[cmd.index("-accel")+1] == "tcg", "TCG required")
        cmd += devices(arch, layer) + kernel_args(OPTIONS)
        with (out/(stem+".log")).open("xb") as f:
            sp.run(cmd, stdin=sp.DEVNULL, stdout=f, stderr=sp.STDOUT, timeout=180, check=True)
        with (out/(stem+".fsck")).open("xb") as f:
            sp.run(["e2fsck", "-fn", layer], stdout=f, stderr=sp.STDOUT, check=True, env={**os.environ, "LC_ALL": "C"})


def capture(args):
    check(args.min_free >= 0, "negative memory floor")
    out = args.report
    meta = dict(image=digest(args.image), options=OPTIONS, arches=args.arch, distros=args.distro,
                rounds=args.rounds, source=digest(SOURCE), platforms={})
    if args.glibc:
        meta["glibc"] = True
    schedule = list(jobs(meta))
    out.mkdir(parents=True)
    disks = {}
    for arch in args.arch:
        sysroot = args.alpine/arch/"probe-sysroot"
        item = dict(firmware=[digest(p) for p in firmware_paths(arch)])
        for distro in args.distro:
            disks[arch, distro], item[distro] = fixture(getattr(args, distro), arch, distro)
        if args.glibc:
            item["glibc"] = linux_glibc.build(arch, sysroot, disks[arch, "debian"], out/arch)
        else:
            build(sysroot, out/arch, arch, SOURCE)
        item["app"] = digest(out/arch)
        meta["platforms"][arch] = item
    (out/"inputs.json").write_text(json.dumps(meta, indent=2)+"\n")
    for arch, distro, stem in schedule:
        while args.min_free and int(Path("/proc/meminfo").read_text().split(
                "MemAvailable:")[1].split()[0]) < args.min_free*1024:
            time.sleep(5)
        print(stem, flush=True)
        launch(out, arch, stem, args.image, disks[arch, distro])
        item = meta["platforms"][arch]
        row = inspect(out, arch, distro, stem, item[distro]["size"], item.get("glibc"))
        print(row["overlap_ticks"], row["timers"], flush=True)
    check(digest(args.image) == meta["image"] and all(digest(d) == meta["platforms"][a][r]["disk"]
          for (a, r), d in disks.items()), "source changed")
    (out/"summary.json").write_text(replay(out))


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--image", type=Path)
    p.add_argument("--alpine", type=Path, default=BASE)
    p.add_argument("--debian", type=Path, default=BASE.parent/"debian/portable")
    p.add_argument("--arch", nargs="+", choices=MACHINES, default=list(MACHINES))
    p.add_argument("--distro", nargs="+", choices=ROOTS)
    p.add_argument("--glibc", action="store_true", help="use the Debian root's dynamic loader and pthreads")
    p.add_argument("--rounds", type=int, default=1)
    p.add_argument("--min-free", type=int, default=7168, help="minimum MemAvailable in MiB")
    group = p.add_mutually_exclusive_group(required=True)
    group.add_argument("--report", type=Path)
    group.add_argument("--replay", type=Path)
    args = p.parse_args()
    if args.replay:
        check(len(sys.argv) == 3, "use --replay DIR alone")
        summary = replay(args.replay)
        check(summary == (args.replay/"summary.json").read_text(), "changed report")
        print(summary, end="")
    elif not args.image:
        p.error("--report requires --image")
    else:
        args.distro = args.distro or (["debian"] if args.glibc else list(ROOTS))
        capture(args)
