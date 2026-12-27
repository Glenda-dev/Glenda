#!/usr/bin/env python3
"""RV64 and AArch64 TCG journal I/O with IRQ, rollback before admission and disk readback."""

import argparse
import json
from pathlib import Path
import re
import shutil
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "smp"))
from run import BASE, build, check, devices, digest, firmware, kernel_args  # noqa: E402

ARCH = "riscv64"
CASES = (
    ("one", 1, "local"),
    ("two", 2, "local"),
    ("four", 4, "auto"),
    ("poll", 2, ""),
    ("legacy-auto", 2, "auto"),
    ("legacy-strict", 2, "local"),
)


ARM_CASES = CASES[:3] + (
    ("eight", 8, "local"),
    ("preload", 2, ""),
) + CASES[3:] + (
    ("offline", 2, ""),
    ("duplicate", 2, ""),
    ("invalid", 2, "other"),
)
ARM_PRELOAD = {"one": 0, "four": 3, "eight": 7, "preload": 1, "offline": 2, "duplicate": 1}
ARM_REJECT = {
    "legacy-strict": "block SPI unavailable",
    "offline": "root CPU unavailable",
    "duplicate": "duplicate root CPU",
    "invalid": "invalid runtime IRQ selection",
}


def cases(arch):
    return ARM_CASES if arch == "aarch64" else CASES


def launch(args, out):
    arch = args.arch
    arm = arch == "aarch64"
    image, disk = args.image.resolve(), args.root.resolve()
    app = out / "probe"
    build(args.sysroot, app, arch, Path(__file__).with_suffix(".c"))
    meta = dict(image=digest(image), disk=digest(disk), size=disk.stat().st_size,
                legacy_loader=digest(args.legacy_loader), probe=digest(app))
    with tempfile.TemporaryDirectory() as td:
        if arm:
            meta["arch"] = arch
        old = Path(td) / "legacy.img"
        shutil.copyfile(image, old)
        sp.run(["mcopy", "-o", "-i", f"{old}@@1048576", args.legacy_loader,
                "::/EFI/BOOT/BOOTAA64.EFI" if arm else "::/EFI/BOOT/BOOTRISCV64.EFI"], check=True)
        meta["legacy_image"] = digest(old)
        check(meta["legacy_image"] != meta["image"], "unchanged loader")
        (out / "inputs.json").write_text(json.dumps(meta, indent=2)+"\n")
        for name, count, mode in cases(arch):
            while args.min_free and int(Path("/proc/meminfo").read_text().split(
                    "MemAvailable:")[1].split()[0]) < args.min_free * 1024:
                time.sleep(5)
            layer = Path(td) / "layer.ext4"
            shutil.copyfile(disk, layer)
            sp.run(["debugfs", "-w", "-R", f"write {app.resolve()} /ioprobe", layer], check=True)
            check(sp.check_output(["debugfs", "-R", "cat /ioprobe", layer]) == app.read_bytes(),
                  "probe installation")
            options = "init=/ioprobe glenda.log=audit glenda.blk.batch=8"
            if arm and name in ARM_PRELOAD:
                options += f" glenda.blk.irq=1 glenda.blk.cpu={ARM_PRELOAD[name]}"
                if name == "duplicate":
                    options += " glenda.blk.cpu=0"
            if mode:
                if not arm:
                    options += " glenda.blk.irq=1"
                options += f" glenda.blk.runtime={mode}"
            else:
                options += " glenda.blk.runtime=poll"
            medium = old if name.startswith("legacy-") else image
            with (out / (name + ".log")).open("xb") as f:
                cmd = firmware(arch, medium, Path(td), count)
                cmd += devices(arch, layer) + kernel_args(options, verbose=True)
                sp.run(cmd + ["-accel", "tcg"], stdin=sp.DEVNULL, stdout=f,
                       stderr=sp.STDOUT, timeout=150, check=True)
            if name != "legacy-strict" and not (arm and name in ARM_REJECT):
                data = sp.check_output(["debugfs", "-R", "cat /io-proof", layer])
                (out / (name + ".bin")).write_bytes(data)
                with (out / (name + ".fsck")).open("xb") as f:
                    sp.run(["e2fsck", "-fn", layer], check=True, stdout=f, stderr=sp.STDOUT)
            print(name, flush=True)
    check(digest(disk) == meta["disk"] and digest(image) == meta["image"], "changed source")


def parse(out, name, count, mode, size, arch=ARCH, *, preload_cpu=None, implicit_fallback=False):
    arm = arch == "aarch64"
    log = out / (name + ".log")
    lines = log.read_text(errors="replace").splitlines()
    row = dict(name=name, digest=digest(log))

    def records(prefix, pattern):
        data = []
        for i, text in enumerate(lines):
            if text.startswith(prefix):
                m = re.fullmatch(prefix + pattern, text)
                check(m, f"{name} malformed {prefix}")
                data.append((i, *map(int, m.groups())))
        return data

    receipts = records("GLENDA:IO_RECEIPT ", r"ticket=(\d+) cpu=(\d+) op=(\d+) offset=(\d+) bytes=(\d+) vectors=(\d+) waits=(\d+)")
    retired = records("GLENDA:IO_RETIRED ", r"tickets=(\d+) reads=(\d+) writes=(\d+) flushes=(\d+) vectors=(\d+) waits=(\d+) failed=0 zeroed=(\d+)")
    ident = {"aarch64": "mpidr", "x86_64": "apic", "loongarch64": "cpuid"}.get(arch, "hart")
    cpus = records("GLENDA:IO_CPU ", rf"cpu=(\d+) {ident}=(\d+) serviced=(\d+)")
    fallback = records("GLENDA:IO_FALLBACK ", "reason=context tickets=0 mode=poll")
    if arm:
        lanes = records("GLENDA:GIC_LANE ", r"cpu=(\d+) mpidr=(\d+) irq=(\d+) private=(\d+)")
        roots = records("GLENDA:ROOT_IRQ ", r"mpidr=(\d+) irq=(\d+) batches=(\d+) vectors=(\d+) waits=(\d+) retired=1")
        contexts = records("GLENDA:ROOT_CONTEXT ", r"cpu=(\d+) mpidr=(\d+) retired=1 zeroed=1 bytes=(\d+)")
        disk = records("GLENDA:RESOURCE instance=1 ",
                       r"virtio=2 transport=1 bdf=0x0 irq=(\d+) pa=0x[a-f0-9]+ bytes=512 va=0x[a-f0-9]+")
        check(len(disk) == 1 and disk[0][1] == (0 if name.startswith("legacy-") else 48), "block grant")
        if name in ARM_REJECT:
            check(not any((receipts, fallback, cpus, lanes, roots, contexts)), "accepted invalid GIC request")
            check([s for s in lines if s.startswith("GLENDA:FAIL")] == ["GLENDA:FAIL " + ARM_REJECT[name]],
                  "unexpected GIC rejection")
            check(not any(s.startswith(("GLENDA:ROOT_READ", "GLENDA:JOURNAL", "GLENDA:MOUNT",
                      "GLENDA:ENVIRONMENT_REAPED")) for s in lines), "unexpected disk access")
            check([r[1:] for r in retired] == ([(0,) * 7] if name == "legacy-strict" else []),
                  "unexpected admission")
            return row
        reads = records("GLENDA:ROOT_READ ", r"bytes=(\d+) ticks=(\d+) hz=(\d+) chains=(\d+) kicks=(\d+) batch=(\d+)")
        check(len(reads) == 1 and reads[0][1] == size == reads[0][4] * (4 << 20)
              and reads[0][4] == reads[0][5] * 8 and reads[0][6] == 8, "incomplete preload")
        preload = ARM_PRELOAD.get(name) if preload_cpu is None else preload_cpu
        check(len(roots) == len(contexts) == int(preload is not None), "preload mode")
        if preload is not None:
            check(lanes and lanes[0][1:4] == (preload, preload, 48)
                  and lanes[0][4] > 0 and lanes[0][4] % 4096 == 0
                  and roots[0][1:4] == (preload, 48, reads[0][5]) and roots[0][4] >= roots[0][3]
                  and contexts[0][1:] == (preload, preload, lanes[0][4])
                  and lanes[0][0] < reads[0][0] < roots[0][0] < contexts[0][0] < lines.index("GLENDA:JOURNAL status=0"),
                  "wrong preload owner or retirement")
            row.update(preload=preload, batches=roots[0][3], root_vectors=roots[0][4], root_waits=roots[0][5])
            lanes = lanes[1:]
        expected = range(count) if mode and name != "legacy-auto" else ()
        check([(c, m, i) for _, c, m, i, _ in lanes] == [(j, j, 48) for j in expected]
              and all(0 < n and not n % 4096 for _, _, _, _, n in lanes), "wrong runtime roots")
    if name == "legacy-strict":
        check(not receipts and not fallback and "GLENDA:FAIL root context unavailable" in lines,
              "strict missing-context request accepted")
        check(not any(s.startswith(("GLENDA:ROOT_READ", "GLENDA:JOURNAL", "GLENDA:MOUNT",
              "GLENDA:ENVIRONMENT_REAPED")) for s in lines), "unexpected disk access")
        check(len(retired) == 1 and not any(retired[0][1:7]) and retired[0][7] > 0,
              "missed partial cleanup")
        return row
    proof, fsck = out / (name + ".bin"), out / (name + ".fsck")
    check(proof.read_bytes() == b"B" * 4096 and b"Pass 5:" in fsck.read_bytes(), "disk readback")
    row.update(data=digest(proof), fsck=digest(fsck))
    check(not any(s.startswith(("GLENDA:FAIL", "GLENDA:BLOCK_ERROR", "GLENDA:STOP_FAILED",
                                "GLENDA:IO_ERROR")) for s in lines), "device failure")
    commits = records("GLENDA:COMMIT ", r"seq=(\d+) blocks=(\d+)")
    flush = records("GLENDA:FLUSH ", r"status=0")
    check(len(commits) == 2 and len(flush) == 3 and commits[0][1]+1 == commits[1][1], "transaction count")
    mark = lines.index(f"GLENDA:CPU_RETIRED count={count}")
    check(lines.index("GLENDA:MOUNT root=2") < commits[0][0] < flush[0][0] < commits[1][0]
          < flush[1][0] < lines.index("TEST_IO_RELOADED") < mark < flush[2][0]
          < lines.index("GLENDA:ENVIRONMENT_REAPED"), "journal order")
    if not mode or name == "legacy-auto":
        check(not receipts and not cpus and not retired, "unexpected IRQ mode")
        expected = bool(mode) or implicit_fallback
        check(len(fallback) == int(expected) and (not expected or fallback[0][0] < commits[0][0]),
              "silent fallback")
        return row
    check(not fallback and len(cpus) == count and len(retired) == 1, "missing IRQ report")
    end, n, reads, writes, barriers, vectors, waits, zeroed = retired[0]
    if arm:
        check(sum(r[4] for r in lanes) == zeroed, "wrong GIC retirement")
    check(flush[2][0] < end < lines.index("GLENDA:ENVIRONMENT_REAPED")
          and 0 < zeroed and zeroed % 4096 == 0, "incomplete teardown")
    check(len(receipts) == n == reads+writes+barriers and reads == 2 and writes > 0 and barriers == 11,
          "incomplete runtime transfers")
    check([sum(r[3] == op for r in receipts) for op in (4, 5, 6)] == [reads, writes, barriers]
          and sum(r[6] for r in receipts) == vectors and sum(r[7] for r in receipts) == waits,
          "wrong operation or interrupt totals")
    by_cpu = [0] * count
    for number, (at, ticket, cpu, op, offset, length, irqs, _) in enumerate(receipts, 1):
        check(number == ticket and cpu < count and irqs and not (offset | length) % 512
              and offset + length <= size and (length == 0) == (op == 6)
              and (op != 6 or not offset), "invalid receipt")
        by_cpu[cpu] += 1
        if at > mark:
            check(cpu == 0, "wrong post-session owner")
    check([r[1] for r in cpus] == list(range(count)) and sorted(r[2] for r in cpus) == list(range(count))
          and [r[3] for r in cpus] == by_cpu, "wrong CPU attribution")
    for i in range(2):
        part = [r for r in receipts if (flush[0][0] if i else 0) < r[0] < flush[i][0]]
        before = [r[3] for r in part if r[0] < commits[i][0]]
        after = [r[3] for r in part if r[0] > commits[i][0]]
        check(before == [4]+[5]*(1-i)+[5, 6]*3 and after[-3:] == [6, 5, 6]
              and after[:-3] and set(after[:-3]) == {5}, "missing barrier")
    check([r[3] for r in receipts if r[0] > mark] == [5, 6], "unmount ordering")
    return dict(**row, cpu=by_cpu, tickets=n, vectors=vectors, waits=waits, zeroed=zeroed)


def replay(out):
    meta = json.loads((out / "inputs.json").read_text())
    check(digest(out / "probe") == meta["probe"], "probe changed")
    arch = meta.get("arch", ARCH)
    check(arch in (ARCH, "aarch64"), "unexpected ISA")
    rows = [parse(out, *case, meta["size"], arch) for case in cases(arch)]
    return json.dumps(dict(inputs=meta, results=rows), indent=2)+"\n"


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--arch", choices=(ARCH, "aarch64"), default=ARCH)
    p.add_argument("--image", type=Path)
    p.add_argument("--legacy-loader", type=Path)
    p.add_argument("--root", type=Path)
    p.add_argument("--sysroot", type=Path)
    p.add_argument("--min-free", type=int, default=0, help="minimum available host RAM in MiB")
    mode = p.add_mutually_exclusive_group(required=True)
    mode.add_argument("--report", type=Path)
    mode.add_argument("--replay", type=Path)
    args = p.parse_args()
    if args.replay:
        actual = replay(args.replay)
        check(actual == (args.replay / "summary.json").read_text(), "changed evidence")
        print(actual, end="")
    elif args.image and args.legacy_loader:
        args.root = args.root or BASE / args.arch / "base.ext4"
        args.sysroot = args.sysroot or BASE / args.arch / "probe-sysroot"
        args.report.mkdir(parents=True)
        launch(args, args.report)
        (args.report / "summary.json").write_text(replay(args.report))
    else:
        p.error("--image and --legacy-loader required")


if __name__ == "__main__":
    main()
