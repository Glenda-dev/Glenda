#!/usr/bin/env python3
"""Cold boot and reboot one disposable guest with GNU tar and parallel pigz."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import subprocess as sp
import tempfile

from run import Guest, command, digest, install, inspect, prepare_layer, require

ARCHES = ("aarch64", "riscv64", "x86_64")
PACKAGES = ("tar", "pigz")
DEFAULT_IMAGE_SHA256 = "4e52e4ba06598d489e35ff44ded21d07851183f0efa18f2ce8463c47a9c2f697"
CREATE = "sh /root/archive.sh create"
COMPRESS = "pigz -n -p 2 -c /root/input.tar >/root/copy.tar.gz"
REJECT = "pigz -t /root/truncated.gz"
RESTORE = "sh /root/archive.sh restore"


def payload():
    return b"".join(sha256(i.to_bytes(4, "little")).digest() * 32 for i in range(2048))


def image_sha256(value):
    if not re.fullmatch(r"[0-9a-fA-F]{64}", value):
        raise argparse.ArgumentTypeError("expected a trusted SHA-256 hex digest")
    return value.lower()


def add_image_option(parser):
    parser.add_argument("--image-sha256", type=image_sha256, default=DEFAULT_IMAGE_SHA256,
                        help="trusted glenda.img SHA-256 (default: %(default)s)")


def trial(arch, image, out, work, expected_image):
    disk = work / "private.ext4"
    (work / "trace").write_text("all\n")
    (work / "payload").write_bytes(payload())
    layer = prepare_layer(arch, disk, None, {
        "/etc/glenda.trace": work / "trace", "/root/payload": work / "payload",
        "/root/archive.sh": Path(__file__).with_suffix(".sh")})
    report = dict(arch=arch, image=expected_image, source=layer["source"], layers=[layer["initial_sha256"]])
    apk = dict(versions={}, install={})
    for phase in ("install", "reboot"):
        require(digest(image / "glenda.img") == expected_image, "unexpected boot image")
        boot = out / phase
        with Guest(arch, boot, disk, image=image) as g:
            launch = json.loads((boot / "launch.json").read_bytes())
            require(launch["image"] == expected_image and launch["layer"] == report["layers"][-1]
                    and launch["manifest"] == report.setdefault("manifest", launch["manifest"]), "boot identity")
            command(g, "uname -m", arch)
            if phase == "install":
                command(g, "/usr/local/bin/probe net", "GLENDA:PROBE PASS net")
                install(g, PACKAGES, apk)
                require(not apk["install"], "package installation")
                report.update(versions=apk["versions"], index=apk["index"])
                command(g, CREATE, "archive-created")
                command(g, COMPRESS)
                command(g, "pigz -t /root/copy.tar.gz")
                command(g, "dd if=/root/copy.tar.gz of=/root/truncated.gz bs=1024 count=1")
                command(g, REJECT, status=1)
                command(g, "rm -r /root/sample /root/input.tar /root/truncated.gz")
            else:
                command(g, "apk info -e tar pigz")
                text = command(g, RESTORE, "archive-restored")
                require(sha256(payload()).hexdigest() + "  sample/data.bin" in text.splitlines(), "binary")
            command(g, "sync")
            g.expect("/ # ")
            g.send("exit 0")
            g.finish(90)
            require(b"GLENDA:FLUSH status=0" in g.serial and b"GLENDA:FAIL" not in g.serial
                    and b"GLENDA:DENIED" not in g.serial, "shutdown")
        with (boot / "fsck.log").open("wb") as log:
            sp.run(["e2fsck", "-fn", disk], check=True, stdout=log, stderr=sp.STDOUT)
        report["layers"].append(digest(disk))
        archive = inspect(disk, "/root/copy.tar.gz")
        if phase == "install":
            (out / "copy.tar.gz").write_bytes(archive)
        else:
            require((out / "copy.tar.gz").read_bytes() == archive, "archive changed")
            require(inspect(disk, "/root/sample/data.bin") == payload(), "offline restore")
    return report


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=ARCHES)
    parser.add_argument("image", type=Path)
    parser.add_argument("out", type=Path)
    add_image_option(parser)
    args = parser.parse_args()
    require(digest(args.image / "glenda.img") == args.image_sha256, "unexpected boot image")
    args.out.mkdir(parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory() as tmp:
        result = trial(args.arch, args.image.resolve(), args.out, Path(tmp), args.image_sha256)
    (args.out / "report.json").write_text(json.dumps(result, indent=2) + "\n")
