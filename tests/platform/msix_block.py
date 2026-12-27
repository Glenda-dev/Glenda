#!/usr/bin/env python3
"""Q35 block MSI-X grants, fallback, physical destination and durable readback."""

import argparse
import os
from pathlib import Path
import select
import shutil
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from plic_runtime import BASE, build, check, devices, digest, firmware, kernel_args, parse

ARCH = "x86_64"
REJECT = {
    "novectors": b"Glenda UEFI failed: requested block MSI-X unavailable",
    "remapping": b"Glenda UEFI failed: block MSI-X remapping unsupported",
    "strict": b"GLENDA:FAIL no authorized Q35 block MSI-X",
}


def reject(cmd, log, marker):
    data = bytearray()
    with sp.Popen(cmd, stdin=sp.DEVNULL, stdout=sp.PIPE, stderr=sp.STDOUT) as proc:
        try:
            end = time.monotonic() + 120
            while time.monotonic() < end and len(data) < 8 << 20:
                if not select.select([proc.stdout], [], [], 1)[0]:
                    continue
                part = os.read(proc.stdout.fileno(), 65536)
                if not part:
                    break
                data.extend(part)
                if marker in data or b"GLENDA:ROOT_READ" in data:
                    break
        finally:
            proc.kill()
            log.write_bytes(data)
    check(marker in data and not any(s in data for s in
          (b"GLENDA:MSIX_LANE", b"GLENDA:ROOT_READ", b"GLENDA:IO_RECEIPT")),
          f"unexpected admission in {log}")


def run(args, case, probe):
    while args.min_free and int(Path("/proc/meminfo").read_text().split(
            "MemAvailable:")[1].split()[0]) < args.min_free * 1024:
        time.sleep(5)
    image = args.default_image if case in ("legacy-auto", "strict", "default") else args.image
    mode = {"legacy-auto": "auto", "default": "", "poll": ""}.get(case, "local")
    with tempfile.TemporaryDirectory() as tmp:
        td = Path(tmp)
        disk = td / "layer.ext4"
        shutil.copyfile(args.root, disk)
        sp.run(["debugfs", "-w", "-R", f"write {probe.resolve()} /ioprobe", disk], check=True)
        check(sp.check_output(["debugfs", "-R", "cat /ioprobe", disk]) == probe.read_bytes(),
              "probe installation")
        options = "init=/ioprobe glenda.log=audit glenda.blk.batch=8"
        if mode:
            options += f" glenda.blk.runtime={mode}"
        cmd = firmware(ARCH, image.resolve(), td, 1) + devices(ARCH, disk)
        index, = (i for i, arg in enumerate(cmd) if arg.startswith("virtio-blk-pci,addr=0x4,"))
        if case == "novectors":
            cmd[index] += ",vectors=0"
        if case == "move":
            cmd[index] = cmd[index].replace("addr=0x4,", "addr=0xd,")
        if case == "remapping":
            cmd += ["-device", "intel-iommu"]
        cmd += kernel_args(options, verbose=True)
        log = args.report / (case + ".log")
        if case in REJECT:
            reject(cmd, log, REJECT[case])
            return
        with log.open("xb") as f:
            sp.run(cmd, stdout=f, stderr=sp.STDOUT, stdin=sp.DEVNULL, timeout=150, check=True)
        data = sp.check_output(["debugfs", "-R", "cat /io-proof", disk])
        (args.report / (case + ".bin")).write_bytes(data)
        with (args.report / (case + ".fsck")).open("xb") as f:
            sp.run(["e2fsck", "-fn", disk], stdout=f, stderr=sp.STDOUT, check=True)
        row = parse(args.report, case, 1, mode, disk.stat().st_size, ARCH)
        text = log.read_text(errors="replace")
        if case == "move":
            check("GLENDA:MSIX_LANE cpu=0 apic=0 bdf=0x68 vector=226 " in text
                  and row["waits"] >= row["vectors"] == row["tickets"], "wrong MSI-X destination")
        else:
            check("GLENDA:MSIX_LANE" not in text, "unexpected MSI-X grant use")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--image", type=Path, required=True)
    p.add_argument("--default-image", type=Path, required=True)
    p.add_argument("--report", type=Path, required=True)
    p.add_argument("--root", type=Path, default=BASE / ARCH / "base.ext4")
    p.add_argument("--sysroot", type=Path, default=BASE / ARCH / "probe-sysroot")
    p.add_argument("--min-free", type=int, default=0)
    args = p.parse_args()
    args.report.mkdir(parents=True)
    probe = args.report / "probe"
    build(args.sysroot, probe, ARCH, Path(__file__).with_name("plic_runtime.c"))
    originals = {p: digest(p) for p in (args.root, args.image, args.default_image)}
    for case in ("novectors", "remapping", "strict", "move", "legacy-auto", "poll", "default"):
        run(args, case, probe)
        print(case, flush=True)
    check(all(digest(path) == expected for path, expected in originals.items()), "changed source")


if __name__ == "__main__":
    main()
