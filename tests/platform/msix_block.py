#!/usr/bin/env python3
"""Q35 and LoongArch virt block MSI-X grants, fallback, physical destination and durable readback."""

import argparse
import json
import os
import re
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
    la = args.arch == "loongarch64"
    image = args.default_image if case in ("legacy-auto", "strict", "default") else args.image
    mode = {"legacy-auto": "auto", "default": "", "poll": "poll"}.get(case, "local")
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
        cmd = firmware(args.arch, image.resolve(), td, 8 if case == "unreachable" else 1)
        if la:
            cmd[cmd.index("-m") + 1] = "1536"
            cmd += ["-accel", "tcg"]
        cmd += devices(args.arch, disk)
        index, = (i for i, arg in enumerate(cmd) if arg.startswith("virtio-blk-pci,addr=0x4,"))
        if case == "novectors":
            cmd[index] += ",vectors=0"
        if case == "move":
            cmd[index] = cmd[index].replace("addr=0x4,", "addr=0xd,")
        if case == "remapping":
            cmd += ["-device", "intel-iommu"]
        cmd += kernel_args(options, verbose=True)
        log = args.report / (case + ".log")
        if marker := rejection(case, args.arch):
            reject(cmd, log, marker)
            return
        with log.open("xb") as f:
            sp.run(cmd, stdout=f, stderr=sp.STDOUT, stdin=sp.DEVNULL, timeout=150, check=True)
        data = sp.check_output(["debugfs", "-R", "cat /io-proof", disk])
        (args.report / (case + ".bin")).write_bytes(data)
        with (args.report / (case + ".fsck")).open("xb") as f:
            sp.run(["e2fsck", "-fn", disk], stdout=f, stderr=sp.STDOUT, check=True)


def cases(arch):
    check(arch in (ARCH, "loongarch64"), "invalid PCI architecture")
    topology = "unreachable" if arch == "loongarch64" else "remapping"
    return ("novectors", topology, "strict", "move", "legacy-auto", "poll", "default")


def rejection(case, arch, legacy=False):
    if arch == "loongarch64" and case == "unreachable" and not legacy:
        return b"GLENDA:FAIL restricted EXTIOI requires worker or async without CPU cycle"
    if arch == "loongarch64" and case in ("strict", "unreachable"):
        return b"GLENDA:FAIL no authorized EXTIOI block MSI-X"
    return REJECT.get(case)


def one(text, pattern):
    matches = re.findall("^" + pattern + "$", text, re.M)
    check(len(matches) == 1, "missing or ambiguous grant evidence")
    return matches[0]


def verify(out, case, arch, size, legacy=False, automatic=False):
    log = out / (case + ".log")
    text = log.read_text(errors="replace")
    row = dict(case=case, log=digest(log))
    marker = rejection(case, arch, legacy)
    la = arch == "loongarch64"
    if marker:
        check(one(text, r"(?:Glenda UEFI failed:|GLENDA:FAIL).*") == marker.decode()
              and not any(s in text for s in ("GLENDA:ROOT_READ", "GLENDA:IO_RECEIPT",
                          "GLENDA:JOURNAL", "GLENDA:IO_FALLBACK", "GLENDA:MOUNT")),
              "wrong grant rejection")
        if case in ("novectors", "remapping"):
            check("GLENDA:ENTRY" not in text, "loader accepted invalid grant")
            return row
    else:
        check(not any(s in text for s in ("Glenda UEFI failed:", "GLENDA:FAIL", "GLENDA:IO_ERROR")),
              "unexpected grant failure")
        check(int(one(text, r"GLENDA:ROOT_DEVICE bytes=(\d+)")) == size, "wrong root size")

    bdf = "0x68" if case == "move" else "0x20"
    check(one(text, r"GLENDA:RESOURCE instance=1 virtio=2 transport=2 bdf=(0x[0-9a-f]+) irq=0 .*")
          == bdf, "wrong PCI grant")
    power = "0x0 sleep_pa=0x100e001c" if la else "0x604 sleep_pa=0x0"
    one(text, "GLENDA:POWER pm1a=" + power + r" sleep_va=0x[0-9a-f]+")
    lanes = [v for v in text.splitlines() if v.startswith(("GLENDA:MSIX_LANE", "GLENDA:EXTIOI_LANE"))]
    count = 4 if case == "unreachable" else int(case == "move")
    check(len(lanes) == count, "unexpected interrupt lanes")
    allocated = 0
    vectors = set()
    for i, lane in enumerate(lanes):
        pattern = (rf"GLENDA:EXTIOI_LANE cpu={i} cpuid={i} bdf={bdf} vector=(\d+) cascade=[2-5]"
                   if la else rf"GLENDA:MSIX_LANE cpu={i} apic={i} bdf={bdf} vector=(226)")
        match = re.fullmatch(pattern + r" private=(\d+)", lane)
        check(match, "unexpected interrupt controller")
        vector, length = map(int, match.groups())
        check(32 <= vector <= 255 and vector not in vectors and length and not length % 4096,
              "invalid MSI-X lane")
        vectors.add(vector)
        allocated += length
    if marker:
        one(text, r"GLENDA:IO_RETIRED tickets=0 reads=0 writes=0 flushes=0 vectors=0 waits=0 failed=0 "
                  + f"zeroed={allocated}")
        return dict(**row, zeroed=allocated)
    mode = {"move": "local", "legacy-auto": "auto"}.get(case, "")
    implicit = automatic and case == "default"
    if automatic and case in ("poll", "default", "legacy-auto"):
        request = "poll" if case == "poll" else "auto"
        one(text, f"GLENDA:IO_POLICY request={request} mode=poll cpus=1 journal=0 writeback=0 refill=0")
    parsed = parse(out, case, 1, mode, size, arch, implicit_fallback=implicit)
    row.update(fsck=parsed["fsck"], data=parsed["data"])
    if case == "move":
        check(parsed["zeroed"] == allocated and parsed["waits"] >= parsed["vectors"] == parsed["tickets"],
              "wrong MSI-X retirement")
        row.update(vector=next(iter(vectors)), tickets=parsed["tickets"], zeroed=allocated)
    return row


def replay(out, arch=None, unbound=False):
    if unbound:
        check(not any((out / f).exists() for f in ("inputs.json", "summary.json")),
              "cannot downgrade bound grant evidence")
        size = int(one((out / "move.log").read_text(errors="replace"), r"GLENDA:ROOT_DEVICE bytes=(\d+)"))
        meta = dict(arch=arch, size=size, probe=digest(out / "probe"))
    else:
        meta = json.loads((out / "inputs.json").read_text())
        fields = {"arch", "size", "probe", "image", "default_image", "disk"}
        if "routing" in meta:
            fields.add("routing")
            check(meta["routing"] in ("forward-v1", "auto-v2"), "unknown controller routing model")
        check(set(meta) == fields
              and (arch is None or arch == meta["arch"])
              and all(re.fullmatch("[0-9a-f]{64}", meta[k]) for k in ("probe", "image", "default_image", "disk"))
              and meta["image"] != meta["default_image"], "invalid grant manifest")
        arch = meta["arch"]
    check(meta["probe"] == digest(out / "probe") and type(meta["size"]) is int and meta["size"] > 0,
          "wrong grant probe or size")
    expected = cases(arch)
    check({p.stem for p in out.glob("*.log")} == set(expected), "wrong grant matrix")
    rows = [verify(out, case, arch, meta["size"], legacy="routing" not in meta,
                   automatic=meta.get("routing") == "auto-v2") for case in expected]
    return json.dumps(dict(bound=not unbound, inputs=meta, results=rows), indent=2) + "\n"


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--arch", choices=(ARCH, "loongarch64"))
    p.add_argument("--image", type=Path)
    p.add_argument("--default-image", type=Path)
    p.add_argument("--root", type=Path)
    p.add_argument("--sysroot", type=Path)
    p.add_argument("--min-free", type=int, default=0)
    mode = p.add_mutually_exclusive_group(required=True)
    mode.add_argument("--report", type=Path)
    mode.add_argument("--replay", type=Path)
    p.add_argument("--unbound", action="store_true", help="legacy raw logs without recorded image hashes")
    args = p.parse_args()
    if args.unbound and not (args.arch and args.replay):
        p.error("--unbound requires --arch and --replay")
    if args.replay:
        report = replay(args.replay, args.arch, args.unbound)
        if not args.unbound:
            check(report == (args.replay / "summary.json").read_text(), "changed grant evidence")
        print(report, end="")
        return
    if not (args.image and args.default_image):
        p.error("--report requires --image and --default-image")
    args.arch = args.arch or ARCH
    args.root = args.root or BASE / args.arch / "base.ext4"
    args.sysroot = args.sysroot or BASE / args.arch / "probe-sysroot"
    args.report.mkdir(parents=True)
    probe = args.report / "probe"
    build(args.sysroot, probe, args.arch, Path(__file__).with_name("plic_runtime.c"))
    originals = {p: digest(p) for p in (args.root, args.image, args.default_image)}
    meta = dict(arch=args.arch, routing="auto-v2", image=originals[args.image], default_image=originals[args.default_image],
                disk=originals[args.root], size=args.root.stat().st_size, probe=digest(probe))
    check(meta["image"] != meta["default_image"], "unchanged default ESP")
    (args.report / "inputs.json").write_text(json.dumps(meta, indent=2) + "\n")
    for case in cases(args.arch):
        run(args, case, probe)
        verify(args.report, case, args.arch, meta["size"], automatic=True)
        print(case, flush=True)
    check(all(digest(path) == expected for path, expected in originals.items()), "changed source")
    (args.report / "summary.json").write_text(replay(args.report))


if __name__ == "__main__":
    main()
