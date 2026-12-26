#!/usr/bin/env python3
"""Exercise the firmware handoff, diagnostic shell and actual kernel ring."""

import argparse
import json
import os
from pathlib import Path
import re
import secrets
import subprocess as sp
import sys
import tempfile

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tests/alpine"))
from console import Guest, PLATFORMS, clean, copy_layer, digest, require
from qemu_platform import kernel_args


def check_header(banner, mode):
    lines = clean(banner).splitlines()
    rows = [line for line in lines if re.match(rb"^\[ *[0-9]+\.[0-9]{3}\] ", line)]
    require(banner.count(b"GLENDA:ENTRY") == 1 and b"GLENDA:FAIL" not in banner, "kernel entry")
    if mode == "quiet":
        require(not rows, "quiet boot printed initialization messages")
    else:
        for content in (b"UEFI", b"MiB available", b"24 authenticated modules", b"24 services bound",
                        b"vda ", b"Mounted /dev/vda", b"eth0", b"Starting PID 1  /bin/sh"):
            require(any(content in row for row in rows), "missing initialization message " + content.decode())
    for content in (b"GBI1 ", b"GLENDA:BINDINGS ", b"GLENDA:IMAGE ", b"GLENDA:CLOCK "):
        require((content in banner) == (mode == "verbose"), "unexpected log level for " + content.decode())


def boot(arch, mode, image, root, directory):
    marker = secrets.token_hex(6)
    line = "root=/dev/vda console=ttyS0,115200n8 check=" + marker
    if mode == "quiet":
        line += " quiet"
    options = kernel_args(line, shell=True, verbose=mode == "verbose")
    expected = line + (" -v" if mode == "verbose" else "") + " init=/bin/sh"
    before = digest(root)
    with tempfile.TemporaryDirectory(prefix="glenda-cmdline-") as tmp:
        disk = Path(tmp) / "root.ext4"
        copy_layer(root, disk)
        with Guest(arch, directory, disk, image, extra=options) as guest:
            banner = guest.expect("/ # ", 240)
            check_header(banner, mode)
            for cmd, answer in (("cat /proc/cmdline", expected), ("uname -m", arch),
                                ("readlink /proc/1/exe", "/bin/sh"),
                                ("dmesg | grep -c '^GLENDA:BINDINGS '", "1")):
                _, body = guest.command(cmd)
                require(answer in body.splitlines(), "bad result for " + cmd)
            ids = []
            for _ in range(2):
                _, body = guest.command("cat /proc/sys/kernel/random/boot_id")
                matches = re.findall(r"(?m)^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$", body)
                require(len(matches) == 1, "invalid boot UUID")
                ids.extend(matches)
            require(ids[0] == ids[1], "boot ID changed during one boot")
            guest.command("sync")
            guest.send("exit 0")
            guest.finish(60)
        data = guest.serial
        require(b"GLENDA:FLUSH status=0" in data and b"GLENDA:ENVIRONMENT_REAPED" in data
                and not re.search(rb"GLENDA:(FAIL|DENIED|STOP_FAILED|BLOCK_ERROR|FLUSH status=-)", data),
                "guest shutdown")
        with (directory / "final.fsck").open("xb") as log:
            sp.run(["e2fsck", "-fn", disk], stdout=log, stderr=sp.STDOUT, check=True)
        require(digest(root) == before, "root image changed")
    return dict(arch=arch, mode=mode, root=before, boot_id=ids[0], cmdline=expected, serial=digest(directory / "serial.log"))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=PLATFORMS, nargs="+")
    parser.add_argument("--image", type=Path, required=True)
    parser.add_argument("--disk", type=Path, required=True, help="directory of Alpine system.ext4 fixtures")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--mode", action="append", choices=["normal", "verbose", "quiet"])
    args = parser.parse_args()
    os.umask(0o077)
    args.output.mkdir(parents=True)
    image = args.image.resolve(strict=True)
    report = dict(image=digest(image / "glenda.img"), boots=[])
    for arch in args.arch:
        for mode in args.mode or ["normal", "verbose", "quiet"]:
            print(arch, mode, flush=True)
            report["boots"].append(boot(arch, mode, image, args.disk / arch / "system.ext4",
                                        args.output / arch / mode))
    require(len({row["boot_id"] for row in report["boots"]}) == len(report["boots"]),
            "boot ID was reused across boots")
    require(digest(image / "glenda.img") == report["image"], "boot image changed")
    (args.output / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print(len(report["boots"]), "kernel command line boots passed")


if __name__ == "__main__":
    main()
