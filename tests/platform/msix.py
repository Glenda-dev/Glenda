#!/usr/bin/env python3
"""Exercise the opt-in PCI RNG MSI-X path on Q35 and its default fallback.

Use --image for the probe ESP and --default-image for a standard ESP.
--bundle DIR expects glenda.img, default.img and x86_64.ext4 in DIR.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import select
import shlex
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "boot"))
from qemu_platform import check, devices, firmware, kernel_args  # noqa: E402

CASES = ("normal", "move", "novectors", "none", "default")
REJECT = b"Glenda UEFI failed: requested RNG MSI-X unavailable"
MARKER = b"GLENDA:MSIX rng "
ANSWER = b"GLENDA_MSIX_RESULT=x86_64"


def digest(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def command(opts, case, image, root, tmp):
    args = firmware(opts.arch, image, tmp, 1)
    rows = devices(opts.arch, root, netdev="user,id=net0,restrict=on", snapshot=True)
    # Only the RNG moves. Leave the disk, NIC and ESP controller unchanged.
    index, = [i for i, arg in enumerate(rows) if arg.startswith("virtio-rng-pci,")]
    check(rows[index - 1] == "-device" and ",addr=0x6," in rows[index],
          "unexpected baseline RNG")
    if case == "move":
        rows[index] = rows[index].replace(",addr=0x6,", ",addr=0xd,")
    elif case == "novectors":
        rows[index] += ",vectors=0"
    elif case == "none":
        del rows[index - 1:index + 1]
    return args + rows + kernel_args(verbose=True, shell=True)


def serial(args, case, output):
    data = bytearray()
    sent = False
    with sp.Popen(args, stdin=sp.PIPE, stdout=sp.PIPE, stderr=sp.STDOUT) as proc:
        try:
            deadline = time.monotonic() + 150
            while len(data) < 8 << 20 and time.monotonic() < deadline:
                if not select.select([proc.stdout], [], [], 0.5)[0]:
                    continue
                part = os.read(proc.stdout.fileno(), 65536)
                if not part:
                    break
                data.extend(part)
                if REJECT in data or ANSWER in data:
                    break
                if re.search(rb"(?:GLENDA:FAIL|Glenda UEFI failed)[^\r\n]*[\r\n]", data):
                    break
                if not sent and b"/ # " in data:
                    proc.stdin.write(b'echo GLENDA_MSIX_RESULT=$(uname -m)\r')
                    proc.stdin.flush()
                    sent = True
        finally:
            if proc.poll() is None:
                proc.terminate()
            if output:
                output.write_bytes(data)
    if case == "novectors":
        check(REJECT in data and MARKER not in data and b"GLENDA:ROOT_DEVICE" not in data,
              f"expected an explicit loader rejection, got {data[-512:]!r}")
    else:
        check(sent and ANSWER in data and b"GLENDA:ROOT_DEVICE bytes=" in data
              and b"GLENDA:FAIL" not in data and b"Glenda UEFI failed" not in data,
              f"shell or root volume unavailable, got {data[-512:]!r}")
    expected = []
    if case in ("normal", "move"):
        bdf = b"0x30" if case == "normal" else b"0x68"
        expected.append(MARKER + b"bdf=" + bdf + b" vector=225 irq completion reset")
    check([line for line in data.splitlines() if line.startswith(MARKER)] == expected,
          f"{case} unexpected interrupt evidence")
    keys = (MARKER, REJECT, b"GLENDA:ROOT_DEVICE bytes=", ANSWER)
    return [line.decode("ascii") for line in data.splitlines() if line.startswith(keys)]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=["x86_64"], default="x86_64")
    parser.add_argument("--bundle", type=Path, default=Path.cwd())
    parser.add_argument("--image", type=Path)
    parser.add_argument("--default-image", type=Path)
    parser.add_argument("--root", type=Path)
    parser.add_argument("--report", type=Path, help="new directory for raw logs and results.json")
    parser.add_argument("--case", choices=("all", *CASES), default="all")
    parser.add_argument("--dry-run", action="store_true")
    opts = parser.parse_args()
    root = opts.root or opts.bundle / f"{opts.arch}.ext4"
    probe = opts.image or opts.bundle / "glenda.img"
    standard = opts.default_image or opts.bundle / "default.img"
    results = {}
    if opts.report and not opts.dry_run:
        opts.report.mkdir(parents=True, exist_ok=False)
    for case in CASES if opts.case == "all" else [opts.case]:
        image = standard if case == "default" else probe
        with tempfile.TemporaryDirectory(prefix="glenda-msix-") as tmp:
            args = command(opts, case, image, root, Path(tmp))
            if opts.dry_run:
                print(shlex.join(args))
                continue
            check(image.is_file() and root.is_file(), "missing ESP or root image")
            output = opts.report / f"{case}.log" if opts.report else None
            evidence = serial(args, case, output)
            results[case] = {"esp_sha256": digest(image), "serial": evidence}
            print(case, *evidence, flush=True)
    if opts.report and not opts.dry_run:
        report = {"arch": opts.arch, "root_sha256": digest(root), "cases": results}
        (opts.report / "results.json").write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    main()
