#!/usr/bin/env python3
"""Exercise relocated VirtIO endpoints using an Alpine trial bundle or explicit image files.

Print all four command pairs without booting
    python3 tests/platform/relocate.py --dry-run
Run one pair on a disposable root copied from a run.py bundle
    python3 tests/platform/relocate.py --bundle DIR --arch x86_64
"""

import argparse
import hashlib
import json
import re
import os
from pathlib import Path
import select
import shlex
import shutil
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "tests/boot"), str(ROOT / "tools/alpine")]
from qemu_platform import PLATFORMS, check, devices, drive_name, firmware, kernel_args  # noqa: E402
from ssh_session import trial  # noqa: E402

# Block, network, entropy, extra block. ARM's 0x200-byte windows land
# in distinct pages. RISC-V exposes eight 0x1000-byte windows.
PCI_POSITIONS = (11, 9, 13, 12)
POSITIONS = {
    "x86_64": PCI_POSITIONS,
    "loongarch64": PCI_POSITIONS,
    "riscv64": (7, 3, 5, 4),
    "aarch64": (29, 10, 19, 24),
}


def relocated(arch, layer, extra=None):
    args = devices(arch, layer)
    pci = arch in ("x86_64", "loongarch64")
    key = "addr=" if pci else "bus=virtio-mmio-bus."

    def address(slot):
        return key + (hex(slot) if pci else str(slot))

    slots = POSITIONS[arch]
    check(len(set(slots)) == 4, "conflicting test positions")
    suffix = "-pci" if pci else "-device"
    targets = {"virtio-" + name + suffix: i for i, name in enumerate(("blk", "net", "rng"))}
    for i, flag in enumerate(args[:-1]):
        if flag != "-device":
            continue
        parts = args[i + 1].split(",")
        if parts[0] not in targets:
            continue
        index = targets.pop(parts[0])
        original = address(index + 4 if pci else index)
        check(parts.count(original) == 1, "unexpected baseline VirtIO address")
        parts[parts.index(original)] = address(slots[index])
        args[i + 1] = ",".join(parts)
    check(not targets, "missing baseline VirtIO endpoint")
    if extra:
        args += [
            "-drive",
            f"if=none,format=raw,readonly=on,id=extra,file={drive_name(extra)}",
            "-device",
            "virtio-blk"
            + suffix
            + ",drive=extra,serial=alternate,"
            + address(slots[3])
            + (",disable-legacy=on" if pci else ""),
        ]
    return args


def reject(args, marker):
    # Neither a hang nor an unrelated firmware error proves rejection.
    with sp.Popen(args, stdin=sp.DEVNULL, stdout=sp.PIPE) as proc:
        data = bytearray()
        deadline = time.monotonic() + 120
        try:
            while time.monotonic() < deadline and len(data) < 8 << 20:
                if not select.select([proc.stdout], [], [], 0.5)[0]:
                    continue
                block = os.read(proc.stdout.fileno(), 65536)
                if not block:
                    break
                data.extend(block)
                check(b"GLENDA:ENTRY" not in data, "kernel entered with ambiguous root")
                if marker.encode() in data:
                    return
            raise RuntimeError(f"missing loader rejection {marker!r}: {data[-1024:]!r}")
        finally:
            if proc.poll() is None:
                proc.kill()


def verify_resources(arch, lines, mask=None):
    # Only the *fixture* knows the QEMU slot layout. Firmware discovery in the
    # image must independently produce these identities and translations.
    if mask is None:
        mask = 7 if arch in ("x86_64", "loongarch64") else 0
    check(len(lines) == (4 if mask & 4 else 5), "unexpected boot event count")
    uart = re.fullmatch(r"GLENDA:CONSOLE kind=(\d+) address=(0x[0-9a-f]+) width=(\d+) shift=(\d+)", lines[0])
    check(uart is not None, "missing console identity")
    kind, address, width, shift = [int(v, 0) for v in uart.groups()]
    typ = {"aarch64": 2, "x86_64": 3}.get(arch, 1)
    check((kind, width, shift) == (typ, 4 if typ == 2 else 1, 0) and address > 0, "wrong UART")
    resources = set()
    for i, device in enumerate((2, 1, 4)):
        pci = mask & (1 << i) != 0
        row = re.fullmatch(
            r"GLENDA:RESOURCE instance=(\d+) virtio=(\d+) transport=(\d+) bdf=(0x[0-9a-f]+) "
            r"irq=(\d+) pa=(0x[0-9a-f]+) bytes=(\d+) va=(0x[0-9a-f]+)", lines[i+1])
        check(row is not None, "missing device event")
        instance, actual, bus, bdf, irq, pa, size, va = [int(v, 0) for v in row.groups()]
        check((instance, actual, bus) == (i+1, device, 2 if pci else 1), "wrong identity")
        check(size >= 56 and pa and va and (pa ^ va) & 4095 == 0, "invalid mapping")
        check(all((pa+size <= p or p+n <= pa) and (va+size <= v or v+n <= va)
                  for p,v,n in resources), "overlapping resources")
        resources.add((pa, va, size))
        position = POSITIONS[arch][i]
        if pci:
            check(bdf == PCI_POSITIONS[i] << 3, "PCI device was not relocated")
            if arch in ("riscv64", "aarch64"):
                check(irq == 0, "unexpected PCI interrupt binding")
        else:
            base, stride, first_irq = (0xa000000, 512, 48) if arch == "aarch64" else (0x10001000, 4096, 1)
            check((bdf,pa,size,irq) == (0,base+position*stride,stride,first_irq+position),
                  "MMIO device was not relocated")
    if not mask & 4:
        check(lines[4] == f"GLENDA:IRQ virtio-rng irq={irq} vector claim ack complete",
              "missing external interrupt delivery")


def matrix(rows):
    check(len(rows) == len(PLATFORMS) and {r["arch"] for r in rows} == set(PLATFORMS),
          "incomplete platform matrix")
    check(len({r["image_sha256"] for r in rows}) == 1 and
          re.fullmatch(r"[0-9a-f]{64}", rows[0]["image_sha256"]), "mixed or unknown images")
    for row in rows:
        check(all(row[k] is True for k in ("ssh","ext4_readback","duplicate_rejected")),
              "incomplete platform checks")
        verify_resources(row["arch"], row["events"])
    return sorted(rows, key=lambda row: row["arch"])


def run(options, arch, duplicate, layout=relocated, rejection=None, mask=None):
    image = options.image or options.bundle / "glenda.img"
    root = options.root or options.bundle / f"{arch}.ext4"
    mirror = options.ssh or options.bundle / "ssh"
    with tempfile.TemporaryDirectory(prefix="glenda-relocate-") as td:
        tmp = Path(td)
        layer = tmp / "root.ext4"
        extra = tmp / "extra.raw" if duplicate else None
        args = (
            firmware(arch, image, tmp, 1) + layout(arch, layer, extra) + kernel_args(verbose=True, shell=True)
        )
        if options.dry_run:
            print(shlex.join(args))
            return
        check(image.is_file() and root.is_file(), "regular ESP and Alpine image files required")
        shutil.copyfile(root, layer)
        layer.chmod(0o600)
        if extra:
            with extra.open("xb") as disk:
                disk.truncate(16 << 20)
            marker = rejection or (
                "ambiguous VirtIO PCI function"
                if arch in ("x86_64", "loongarch64")
                else "ambiguous VirtIO MMIO device"
            )
            reject(args, marker)
            print(arch, "rejected", marker, flush=True)
            return
        token = os.urandom(16).hex()
        path = "/root/relocate-" + token
        command = (
            f'test "$(uname -m)" = {arch} && grep "^/dev/vda / ext4 rw" /proc/mounts && '
            f'printf %s {token} > {path} && sync && test "$(cat {path})" = {token}'
        )
        log = []
        check(trial(arch, mirror, layer, args, command, on_boot=log.append) == 0, "guest SSH read/write failed")
        lines = [line for line in log[0].splitlines() if line.startswith(("GLENDA:CONSOLE ", "GLENDA:RESOURCE ", "GLENDA:IRQ "))]
        print(*lines, sep="\n", flush=True)
        verify_resources(arch, lines, mask)
        actual = sp.check_output(["debugfs", "-R", f"cat {path}", layer])
        check(actual == token.encode(), "persisted root contents differ")
        print(arch, "SSH and ext4 readback passed", flush=True)
        return lines


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=PLATFORMS)
    parser.add_argument("--bundle", type=Path, default=Path.cwd())
    parser.add_argument("--image", type=Path)
    parser.add_argument("--root", type=Path)
    parser.add_argument("--ssh", type=Path, help="offline Dropbear mirror")
    parser.add_argument("--case", choices=("both", "move", "duplicate"), default="both")
    parser.add_argument("--dry-run", action="store_true")
    parser.add_argument("--report", type=Path)
    parser.add_argument("--matrix", type=Path, nargs="+", help="recheck the four individual reports")
    args = parser.parse_args()
    if args.matrix:
        print(json.dumps(matrix([json.loads(p.read_text()) for p in args.matrix]), sort_keys=True, indent=2))
        return
    if args.report and (args.case != "both" or args.dry_run):
        parser.error("complete report requires both live checks")
    if not args.dry_run and not args.arch:
        parser.error("select one --arch for a live run")
    for arch in [args.arch] if args.arch else PLATFORMS:
        if args.case != "duplicate":
            lines = run(args, arch, False)
        if args.case != "move":
            run(args, arch, True)
        if args.report and not args.dry_run:
            check(args.case == "both", "complete report requires move and duplicate")
            image = args.image or args.bundle / "glenda.img"
            with image.open("rb") as fp:
                digest = hashlib.file_digest(fp, "sha256").hexdigest()
            with args.report.open("x") as out:
                json.dump(dict(arch=arch, image_sha256=digest, events=lines,
                            ssh=True, ext4_readback=True, duplicate_rejected=True),
                            out, indent=2, sort_keys=True)
                out.write("\n")


if __name__ == "__main__":
    main()
