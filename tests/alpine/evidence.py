#!/usr/bin/env python3
"""Collect serial logs and check evidence coverage. Never certifies guest execution."""

import argparse
import hashlib
import json
from pathlib import Path
import sys
import uuid

REQUIRED = {
    "boot": "uefi high_address virtio_blk ext4 journal root_mount dynamic_views missing_disk",
    "A1": "sh_pid1 stdio musl auxv tls syscall_result proc_self interactive_io",
    "A2": "fork cow exec pipe redirect append reread shared_offset short_io eof signal wait rt_sigreturn",
    "A3": "hardlink sparse xattr rename sentinel sync pid1_exit reap progress",
    "B1": "signed_base reboot sentinel_readback inode_readback init_pid1 sysinit boot default failures mounts getty",
    "B2": "login tty foreground ctrl_c echo child service_start status restart stop",
    "N1": "address route neighbor udp tcp loopback dns nxdomain dns_tcp cache timeout controlled_https",
    "N2": "gateway outbound reply timeout retransmit musl_dns official_repo clock chain hostname",
    "faults": "dns no_route bad_cert bad_index disk_full interrupted_install unclean_replay",
}
for network in ("N1", "N2"):
    REQUIRED[network] += (" virtio_net clean_cache absent_package signed_index signed_package update"
                          " install_exit version database files execution reboot_execution")
REQUIRED["dependencies"] = "new_dependency"


def check(ok, message):
    if not ok:
        raise ValueError(message)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def collect(args):
    manifest = json.loads((args.fixture / "manifest.json").read_text())
    check(digest(args.disk) == manifest["base_sha256"] and
          not args.disk.samefile(args.fixture / "base.ext4"), "expected a fresh writable copy")
    args.bundle.mkdir()
    report = {"arch": manifest["arch"], "volume": manifest["volume"],
              "base_sha256": manifest["base_sha256"], "run": uuid.uuid4().hex,
              "environment": args.environment, "revision": args.revision,
              "machine": args.machine, "drivers": args.drivers,
              "image_sha256": digest(args.image), "product_sha256": digest(args.product),
              "configuration_diff": None, "stages": {}}
    print("run identifier", report["run"], file=sys.stderr, flush=True)
    log = args.bundle / "serial.log"
    with log.open("xb") as stream:
        while chunk := sys.stdin.buffer.read1(65536):
            stream.write(chunk)
            stream.flush()
    report["serial_sha256"] = digest(log)
    report["final_sha256"] = digest(args.disk)
    for stage, keys in REQUIRED.items():
        report["stages"][stage] = {"state": "untested", "exit": None,
                                    "lines": dict.fromkeys(keys.split())}
    (args.bundle / "review.json").write_text(json.dumps(report, indent=2) + "\n")


def review(args):
    report = json.loads((args.bundle / "review.json").read_text())
    log = args.bundle / "serial.log"
    check(digest(log) == report["serial_sha256"], "serial log changed")
    check(report["environment"] in ("glenda-qemu", "glenda-hardware"), "wrong environment")
    manifest = json.loads((args.fixture / "manifest.json").read_text())
    for key in ("arch", "volume", "base_sha256"):
        check(report[key] == manifest[key], key + " mismatch")
    check(digest(args.fixture / "base.ext4") == report["base_sha256"], "baseline changed")
    check(report["image_sha256"] == digest(args.image) and
          report["product_sha256"] == digest(args.product), "image or product mismatch")
    check(report["final_sha256"] == digest(args.disk), "final disk changed")
    lines = log.read_bytes().splitlines()
    for key in ("machine", "drivers", "revision", "configuration_diff"):
        if not isinstance(report.get(key), str) or not report[key].strip():
            print("missing", key)
    if report["base_sha256"] == report["final_sha256"]:
        print("no persistent changes")
    for name, keys in REQUIRED.items():
        stage = report["stages"].get(name, {})
        state = stage.get("state", "missing")
        if state != "observed":
            print(name, state if state in ("missing", "untested", "blocked", "failed") else "invalid")
            continue
        if type(stage.get("exit")) is not int or stage["exit"] != 0:
            print(name, "failed or missing exit status")
            continue
        missing = []
        for key in keys.split():
            index = stage.get("lines", {}).get(key)
            if type(index) is not int or not 1 <= index <= len(lines) or not lines[index-1].strip():
                missing.append(key)
        print(name, "missing " + " ".join(missing) if missing else "requires manual review")
    sys.exit(6)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(required=True)
    for action in (collect, review):
        sub = commands.add_parser(action.__name__)
        sub.set_defaults(action=action)
        for arg in ("fixture", "disk", "image", "product", "bundle"):
            sub.add_argument(arg, type=Path)
        if action == collect:
            sub.add_argument("--environment", required=True, choices=["glenda-qemu", "glenda-hardware"])
            for arg in ("machine", "drivers", "revision"):
                sub.add_argument("--" + arg, required=True)
    args = parser.parse_args()
    try:
        args.action(args)
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as error:
        print("invalid evidence:", error, file=sys.stderr)
        sys.exit(6)
