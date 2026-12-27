#!/usr/bin/env python3
"""Boot a non-preset volume with a relocated journal and resize reserve."""

import argparse
import json
from pathlib import Path
import re
import struct
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from plic_runtime import ARCH, BASE, build, check, devices, digest, firmware, kernel_args  # noqa: E402
from run import MACHINES  # noqa: E402

SOURCE = Path(__file__).with_name("plic_runtime.c")
INTERRUPTS = ("aarch64", "riscv64")

SIZE = 768 << 20
BLOCK = 4096
LOCATION = 10000


def read_layout(path):
    with path.open("rb") as f:
        f.seek(1024)
        sb = f.read(1024)
        f.seek(BLOCK + 8)
        address = f.read(4)
        table, = struct.unpack("<I", address)
        f.seek(table * BLOCK + 7 * 256 + 40)
        return sb + address + f.read(60)


def layout(block_group):
    check(len(block_group) == 1024 + 4 + 60, "missing layout")
    sb = block_group[:1024]
    reserve, = struct.unpack_from("<H", sb, 206)
    table, = struct.unpack_from("<I", block_group, 1024)
    journal, = struct.unpack_from("<I", block_group, 1048)
    check(sb[268:328] == block_group[1028:] and table == reserve + 6 and journal == LOCATION
          and reserve != SIZE // (2048 * BLOCK) - 1, "relocated journal mismatch")
    return table, journal, reserve


def inspect(out, meta):
    arch = meta["arch"]
    check(arch in MACHINES and meta["source"] == digest(SOURCE) and
          meta["probe"] == digest(out / "probe") and meta["size"] == SIZE, "probe or geometry changed")
    block_group = (out / "layout.bin").read_bytes()
    table, journal, reserve = layout(block_group)
    log = out / "console.log"
    text = log.read_text(errors="replace")
    lines = text.splitlines()
    order = [f"GLENDA:ROOT_DEVICE bytes={SIZE}", "TEST_IO_RELOADED",
             "GLENDA:CPU_RETIRED count=4", "GLENDA:ENVIRONMENT_REAPED"]
    check(all(lines.count(s) == 1 for s in order) and sorted(order, key=lines.index) == order
          and not any(s.startswith(("GLENDA:FAIL", "GLENDA:FAULT ", "GLENDA:BLOCK_ERROR",
                                    "GLENDA:IO_REJECTED", "GLENDA:IO_FALLBACK")) for s in lines),
          "boot or shutdown")
    commits = [tuple(map(int, m)) for m in re.findall(r"^GLENDA:COMMIT seq=(\d+) blocks=(\d+)$", text, re.M)]
    check(len(commits) == 2 and commits[1][0] == commits[0][0] + 1 and
          all(n > 0 for _, n in commits) and lines.count("GLENDA:FLUSH status=0") == 3 and
          text.count("GLENDA:SYNC_STATS count=3 barriers=11 ") == 1, "missing durable transaction")
    irq = arch in INTERRUPTS
    writes = len(re.findall(fr" op=5 offset={BLOCK * journal} bytes=4096 vectors=", text))
    phases = re.findall(r"^GLENDA:IO_JOURNAL id=\d+ phase=(\d+)$", text, re.M)
    tickets = re.findall(r"^GLENDA:IO_RECEIPT ticket=(\d+) ", text, re.M)
    if irq:
        check(writes == 4 and list(map(int, phases)) == list(range(1, 6)) * 2 and
              list(map(int, tickets)) == list(range(1, len(tickets)+1)) and
              text.count(f"GLENDA:IO_RETIRED tickets={len(tickets)} ") == 1, "journal IRQ receipts")
    else:
        check(not tickets and not phases and not writes, "unexpected IRQ mode")
    fsck = out / "check.log"
    check(b"Pass 5:" in fsck.read_bytes() and (out / "readback").read_bytes() == b"B" * BLOCK,
          "unconfirmed file contents")
    return dict(inputs=meta, table=table, journal=journal, reserve=reserve, commits=commits,
                irq=irq, tickets=len(tickets), barriers=11, headers=writes,
                log=digest(log), fsck=digest(fsck), layout=digest(out / "layout.bin"),
                readback=digest(out / "readback"))


def run(args):
    out = args.report
    out.mkdir(parents=True)
    app = out / "probe"
    arch = args.arch
    build(args.sysroot or BASE / arch / "probe-sysroot", app, arch, SOURCE)
    image = args.image.resolve()
    orig = digest(image)
    inputs = dict(arch=arch, source=digest(SOURCE), image=orig, probe=digest(app), size=SIZE)
    (out / "inputs.json").write_text(json.dumps(inputs, indent=2) + "\n")
    with tempfile.TemporaryDirectory() as td:
        disk = Path(td) / "trial.ext4"
        sp.run(["mke2fs", "-q", "-t", "ext4", "-b4096", "-G2", "-i16384",
                "-O", "^orphan_file,^metadata_csum_seed", "-E", "resize=33554432",
                "-J", f"size=16,location={LOCATION}", disk, f"{SIZE >> 20}M"], check=True)
        sp.run(["debugfs", "-w", "-R", f"write {app.resolve()} /ioprobe", disk], check=True)
        check(sp.check_output(["debugfs", "-R", "cat /ioprobe", disk]) == app.read_bytes(), "probe")
        snapshot = read_layout(disk)
        geo = layout(snapshot)
        (out / "layout.bin").write_bytes(snapshot)
        cmd = firmware(arch, image, Path(td), 4)
        cmd[cmd.index("-m")+1] = "3072"
        options = "init=/ioprobe glenda.log=audit glenda.blk.batch=8 glenda.smp.batch=1"
        if arch in INTERRUPTS:
            options += " glenda.blk.irq=1 glenda.blk.runtime=async"
        cmd += devices(arch, disk) + kernel_args(options, verbose=True)
        if "-accel" not in cmd:
            cmd.extend(["-accel", "tcg"])
        check(cmd[cmd.index("-accel")+1] == "tcg", "TCG required for comparison")
        while int(Path("/proc/meminfo").read_text().split("MemAvailable:")[1].split()[0]) <= 6291456:
            time.sleep(4)
        log = out / "console.log"
        with log.open("xb") as f:
            sp.run(cmd, stdin=sp.DEVNULL, stdout=f, stderr=sp.STDOUT,
                   timeout=180, check=True)
        with (out / "check.log").open("xb") as f:
            sp.run(["e2fsck", "-fn", disk], check=True, stdout=f, stderr=sp.STDOUT)
        data = sp.check_output(["debugfs", "-R", "cat /io-proof", disk])
        check(data == b"B" * BLOCK and layout(read_layout(disk)) == geo and digest(image) == orig, "readback")
        (out / "readback").write_bytes(data)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--arch", choices=MACHINES, default=ARCH)
    p.add_argument("--image", type=Path)
    p.add_argument("--sysroot", type=Path)
    mode = p.add_mutually_exclusive_group(required=True)
    mode.add_argument("--report", type=Path)
    mode.add_argument("--replay", type=Path)
    args = p.parse_args()
    out = args.report or args.replay
    if args.report:
        if not args.image:
            p.error("--report requires an image")
        run(args)
    data = json.dumps(inspect(out, json.loads((out / "inputs.json").read_text())), indent=2) + "\n"
    summary = out / "summary.json"
    if args.report:
        summary.write_text(data)
    else:
        check(summary.read_text() == data, "changed report")
        print(data, end="")
