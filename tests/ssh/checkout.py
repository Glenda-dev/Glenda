#!/usr/bin/env python3
"""Check the repository SSH command interface against a running Glenda guest."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess as sp
import sys

ROOT = Path(__file__).resolve().parents[2]


def check(arch, image, output, mirror, server):
    args = [sys.executable, "-B", ROOT / "tools/selfhost/ssh.py", arch, "--image", image,
            "--server", server, "--output", output]
    if mirror is not None:
        args += ["--mirror", mirror]
    marker = os.urandom(16).hex()
    payload = os.urandom(65537)
    command = f'test ! -t 0 && test ! -t 1 && uname -m && cat && printf {marker} >&2 && exit 37'
    result = sp.run([*args, "--command", command], input=payload, capture_output=True, timeout=600)
    if (result.returncode != 37 or result.stdout != arch.encode() + b'\n' + payload
            or result.stderr != marker.encode()):
        raise RuntimeError(f"SSH stream mismatch: exit {result.returncode}, "
                           f"{len(result.stdout)} stdout bytes, stderr tail {result.stderr[-500:]!r}")
    report = (output / "report.json").read_text()
    info = json.loads(report)
    if (marker in report or info["arch"] != arch or info["server"] != server
            or info["remote_exit"] != 37 or info["status"] != "pass" or info["fsck"] != 0
            or info["offline"] != (mirror is not None) or "ssh_exit" in info
            or set(info["cleanup"]) != {"temporary_volume_removed", "guest_key_removed",
                                        "host_key_directory_removed", "guest_authorization_removed"}
            or not all(info["cleanup"].values())
            or info["image"] != sha256((image / "glenda.img").read_bytes()).hexdigest()
            or list(output.iterdir()) != [output / "report.json"]):
        raise RuntimeError("SSH report or cleanup mismatch")
    print(arch, server, info["version"], len(payload), "binary bytes, stderr and status passed")


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=("aarch64", "riscv64", "x86_64"))
    parser.add_argument("--image", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--mirror", type=Path)
    mode.add_argument("--openssh", action="store_true")
    args = parser.parse_args()
    check(args.arch, args.image, args.output, args.mirror, "openssh" if args.openssh else "dropbear")
