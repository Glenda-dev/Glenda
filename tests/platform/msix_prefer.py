#!/usr/bin/env python3
"""Exercise PCI block MSI-X preference with a single boot image, or replay the evidence."""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
import automatic
import msix_block as blk
from journal_report import filesystem
from plic_journal import Once
from plic_runtime import check, digest
from runtime_report import check_probe, epoch, load

REASONS = dict(normal="available", move="available", novectors="no-vectors",
               strict="no-vectors", remapping="remapping")


def cases(arch):
    check(arch in automatic.PCI, "unsupported PCI architecture")
    return tuple(c for c in REASONS if arch == "x86_64" or c != "remapping")


def plan(arch, case):
    check(case in cases(arch), "unsupported PCI case")
    reason = REASONS[case]
    grant = int(reason == "available")
    options = automatic.plan(arch, "four")["options"]
    if case == "strict":
        options = options.replace("runtime=auto", "runtime=async")
    return dict(case=case, grant=grant, reason=reason, options=options,
                mode="reject" if case == "strict" else "async" if grant else "poll",
                bdf="0x68" if case == "move" else "0x20")


def command(arch, case, image, td, disk):
    p = plan(arch, case)
    cmd = blk.firmware(arch, image.resolve(), td, 4)
    if arch == "loongarch64":
        cmd[cmd.index("-m")+1] = "1536"
    if "-accel" not in cmd:
        cmd += ["-accel", "tcg"]
    check(cmd[cmd.index("-accel")+1] == "tcg", "expected TCG")
    cmd += blk.devices(arch, disk)
    index, = (i for i, arg in enumerate(cmd) if arg.startswith("virtio-blk-pci,addr=0x4,"))
    if p["reason"] == "no-vectors":
        cmd[index] += ",vectors=0"
    if case == "move":
        cmd[index] = cmd[index].replace("addr=0x4,", "addr=0xd,")
    if case == "remapping":
        cmd += ["-device", "intel-iommu"]
    return cmd + blk.kernel_args(p["options"])


def authority(lines, arch, p):
    text = "\n".join(lines)
    expected = f"GLENDA:BLK_MSIX policy=prefer grant={p['grant']} reason={p['reason']}"
    check(text.count("GLENDA:BLK_MSIX") == lines.count(expected) == lines.count("GLENDA:ENTRY") == 1
          and lines.index(expected) < lines.index("GLENDA:ENTRY"), "missing or incorrect preference")
    check(not any(s in text for s in ("Glenda UEFI failed:", "GLENDA:FAULT", "GLENDA:IO_ERROR",
              "GLENDA:IO_STORED", "GLENDA:ROOT_IRQ", "GLENDA:EXTIOI_FORWARD", "GLENDA:BLOCK_ERROR",
              "GLENDA:STOP_FAILED", "GLENDA:IO_CANCEL_ERROR")), "unexpected PCI boot failure or routing")
    bdf = p["bdf"]
    check(blk.one(text, r"GLENDA:RESOURCE instance=1 virtio=2 transport=2 bdf=(0x[0-9a-f]+) irq=0 .*")
          == bdf and text.count("GLENDA:RESOURCE instance=1 ") == 1, "wrong block device")
    la = arch == "loongarch64"
    power = "0x0 sleep_pa=0x100e001c" if la else "0x604 sleep_pa=0x0"
    blk.one(text, "GLENDA:POWER pm1a="+power+r" sleep_va=0x[0-9a-f]+")
    lanes = [v for v in lines if v.startswith(("GLENDA:MSIX_LANE", "GLENDA:EXTIOI_LANE"))]
    check(len(lanes) == 4*p["grant"], "wrong lane count")
    allocated, vectors = 0, []
    for i, lane in enumerate(lanes):
        pattern = (rf"GLENDA:EXTIOI_LANE cpu={i} cpuid={i} bdf={bdf} vector=(\d+) cascade=[2-5]"
                   if la else rf"GLENDA:MSIX_LANE cpu={i} apic={i} bdf={bdf} vector=(226)")
        m = re.fullmatch(pattern + r" private=(\d+)", lane)
        check(m, "wrong interrupt controller or instance")
        vector, length = map(int, m.groups())
        check(32 <= vector <= 255 and (not la or vector not in vectors)
              and length > 0 and not length % 4096, "invalid lane")
        allocated += length
        vectors.append(vector)
    if lanes:
        check(blk.one(text, r"GLENDA:IO_RETIRED .* failed=0 zeroed=(\d+)") == str(allocated),
              "incomplete PCI retirement")
        generation = epoch(lines)
        check(all(row[-1] == generation for row in automatic.records(
            lines, "IO_PENDING", r"id=\d+ slot=1 tid=1 generation=(\d+)")), "stale continuation")
    return dict(lanes=vectors, zeroed=allocated)


def read(out, arch, case, size):
    p = plan(arch, case)
    log = out/(case+".log")
    lines = log.read_text(errors="replace").splitlines()
    p.update(authority(lines, arch, p))
    if case == "strict":
        check(len([v for v in lines if v.startswith("GLENDA:IO_")]) == 1
              and not any(v.startswith(("GLENDA:ROOT_", "TEST_IO_", "GLENDA:FLUSH", "GLENDA:COMMIT"))
                          for v in lines), "activity after denied admission")
        p.update(blk.verify(out, case, arch, size))
        return p
    policy = "four" if p["grant"] else "fallback"
    result = automatic.inspect(lines, arch, policy, size, bdf=p["bdf"])
    del result["case"], result["boot"]
    proof, fsck = out/(case+".bin"), out/(case+".fsck")
    check(proof.read_bytes() == b"B"*4096, "wrong disk contents")
    volume = filesystem(fsck.read_text(), arch)
    return dict(**p, **result, log=digest(log), proof=digest(proof), fsck=digest(fsck), volume=volume)


def run(args, case):
    out, arch = args.report, args.arch
    with tempfile.TemporaryDirectory() as tmp:
        td = Path(tmp)
        disk = td/"layer.ext4"
        shutil.copyfile(args.root, disk)
        probe = out/"probe"
        installed = sp.check_output(["debugfs", "-w", "-R", f'write "{probe.resolve()}" /ioprobe', disk])
        check(b"Allocated inode:" in installed and sp.check_output(
            ["debugfs", "-R", "cat /ioprobe", disk]) == probe.read_bytes(), "probe installation")
        cmd = command(arch, case, args.image, td, disk)
        log = out/(case+".log")
        if case == "strict":
            before = digest(disk)
            blk.reject(cmd, log, blk.rejection(case, arch))
            check(digest(disk) == before, "rejected boot changed the disk")
            return
        with log.open("xb") as f:
            sp.run(cmd, stdin=sp.DEVNULL, stdout=f, stderr=sp.STDOUT, timeout=150, check=True)
        (out/(case+".bin")).write_bytes(sp.check_output(["debugfs", "-R", "cat /io-proof", disk]))
        with (out/(case+".fsck")).open("xb") as f:
            sp.run(["e2fsck", "-fn", disk], stdout=f, stderr=sp.STDOUT, check=True,
                   env={**os.environ, "LC_ALL": "C"})


def replay(out, arch=None, image=None, root=None):
    raw = out/"inputs.json"
    meta = load(raw.read_text())
    check(set(meta) == {"arch", "image", "disk", "size", "source", "probe"}
          and (arch is None or meta["arch"] == arch), "wrong inputs or architecture")
    arch = meta["arch"]
    required = {"inputs.json", "probe"}
    for case in cases(arch):
        required.add(case+".log")
        if case != "strict":
            required.update((case+".fsck", case+".bin"))
    check({v.name for v in out.iterdir()} - {"summary.json"} == required, "wrong evidence set")
    check_probe(out, "probe", arch)
    check(type(meta["size"]) is int and meta["size"] > 0 and not meta["size"] % (32 << 20)
          and all(re.fullmatch("[0-9a-f]{64}", meta[k]) for k in ("disk", "image"))
          and digest(out/"probe") == meta["probe"] and digest(automatic.SOURCE) == meta["source"]
          and (image is None or digest(image) == meta["image"])
          and (root is None or (digest(root) == meta["disk"] and root.stat().st_size == meta["size"])),
          "wrong boot media or probe")
    runs = [read(out, arch, case, meta["size"]) for case in cases(arch)]
    check(len({v["log"] for v in runs}) == len(runs), "repeated boot")
    return json.dumps(dict(inputs=meta, metadata=digest(raw), runs=runs), indent=2)+"\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    mode = parser.add_mutually_exclusive_group(required=True)
    for flag in ("--report", "--replay"):
        mode.add_argument(flag, type=Path, action=Once)
    parser.add_argument("--arch", choices=automatic.PCI, action=Once)
    for flag in ("--image", "--root", "--sysroot"):
        parser.add_argument(flag, type=Path, action=Once)
    parser.add_argument("--min-free", type=int, action=Once)
    a = parser.parse_args()
    if a.replay:
        if a.sysroot is not None or a.min_free is not None:
            parser.error("capture options in replay")
        report = replay(a.replay, a.arch, a.image, a.root)
        check((a.replay/"summary.json").read_bytes() == report.encode(), "changed preference evidence")
    else:
        if not a.image or (a.min_free or 0) < 0:
            parser.error("capture requires --image and a nonnegative memory threshold")
        a.arch = a.arch or blk.ARCH
        a.root = a.root or blk.BASE/a.arch/"base.ext4"
        a.sysroot = a.sysroot or blk.BASE/a.arch/"probe-sysroot"
        out = a.report
        out.mkdir(parents=True)
        blk.build(a.sysroot, out/"probe", a.arch, automatic.SOURCE)
        meta = dict(arch=a.arch, image=digest(a.image), disk=digest(a.root), size=a.root.stat().st_size,
                    source=digest(automatic.SOURCE), probe=digest(out/"probe"))
        (out/"inputs.json").write_text(json.dumps(meta, indent=2)+"\n")
        for case in cases(a.arch):
            while a.min_free and int(Path("/proc/meminfo").read_text().split(
                    "MemAvailable:")[1].split()[0]) < a.min_free*1024:
                time.sleep(5)
            print(a.arch, case, file=sys.stderr, flush=True)
            run(a, case)
            read(out, a.arch, case, meta["size"])
        report = replay(out, a.arch, a.image, a.root)
        (out/"summary.json").write_text(report)
    print(report, end="")


if __name__ == "__main__":
    main()
