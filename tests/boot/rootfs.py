#!/usr/bin/env python3
"""Boot-check an unlabelled Linux ext4 volume without provisioning the root."""

import argparse
import json
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "tests/alpine"), str(ROOT / "tools/selfhost")]
from console import Guest, PLATFORMS, copy_layer, digest, require
from run import RAM, command, ssh


def launch(arch, image, disk, directory):
    mib, remainder = divmod(disk.stat().st_size, 1 << 20)
    require(not remainder and mib in RAM, "unsupported ext4 disk size")
    return command(arch, image, disk, directory, memory_mib=RAM[mib], persist=True)


def verify(raw, size, shutdown):
    # Require this disk's complete mount sequence and a successful shutdown
    # flush. A flush from an earlier write or sync is insufficient.
    lines = raw.splitlines()
    previous = -1
    for event in (f"GLENDA:ROOT_DEVICE bytes={size}".encode(), b"GLENDA:JOURNAL status=0",
                  b"GLENDA:MOUNT root=2", b"GLENDA:ROOT_AUTHORIZED epoch=1"):
        require(lines.count(event) == 1 and lines.index(event) > previous, "bad root mount sequence")
        previous = lines.index(event)
    tail = raw[shutdown:].splitlines()
    require(not any(b"GLENDA:" + marker in raw for marker in
                    (b"FAIL", b"FAULT", b"DENIED", b"EXCEPTION", b"BOOT_ABORTED"))
            and not ssh.storage_fault(raw) and b"GLENDA:FLUSH status=0" in tail
            and raw.count(b"GLENDA:ENVIRONMENT_REAPED") == 1
            and tail[-1] == b"GLENDA:ENVIRONMENT_REAPED", "bad root shutdown")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=PLATFORMS)
    parser.add_argument("--image", type=Path, required=True)
    parser.add_argument("--disk", type=Path, required=True)
    args = parser.parse_args()
    os.umask(0o077)
    parent = ROOT / "target/reports/rootfs"
    parent.mkdir(exist_ok=True, parents=True)
    report = Path(tempfile.mkdtemp(dir=parent, prefix=args.arch + "-"))
    source = args.disk.resolve(strict=True)
    print("Guest evidence", report, flush=True)
    original = digest(source)
    with tempfile.TemporaryDirectory(prefix="glenda-rootfs-") as tmp:
        disk = Path(tmp) / "root.ext4"
        copy_layer(source, disk)
        with Guest(args.arch, report / "boot", disk, args.image.resolve(), cmd_builder=launch) as guest:
            guest.expect("# ", 480)
            for command_line, expected in (
                ("uname -m", args.arch),
                ("cat /proc/cmdline", "glenda.log=audit init=/bin/sh"),
                ("readlink /proc/1/exe", "/bin/sh"),
            ):
                _, text = guest.command(command_line)
                require(expected in text.splitlines(), "unexpected result for " + command_line)
            guest.command("sync", 120)
            guest.send("exit 0")
            guest.finish(120)
        verify(guest.serial, source.stat().st_size, guest.sent[-1]["offset"])
        with (report / "final.fsck").open("xb") as log:
            sp.run(["e2fsck", "-fn", disk], stdout=log, stderr=sp.STDOUT, check=True)
        require(digest(source) == original, "source disk changed")
        result = dict(arch=args.arch, source=original, image=digest(args.image / "glenda.img"),
                      serial=digest(report / "boot/serial.log"), status="pass")
        (report / "report.json").write_text(json.dumps(result, indent=2) + "\n")
        print(json.dumps(result))


if __name__ == "__main__":
    main()
