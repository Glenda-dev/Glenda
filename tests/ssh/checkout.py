#!/usr/bin/env python3
"""Check the repository SSH command interface against a running Glenda guest."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import signal
import subprocess as sp
import sys
from drive_pty import interactive

ROOT = Path(__file__).resolve().parents[2]


def check(arch, image, output, mirror, server, *, terminal=False, hangup=False):
    args = [sys.executable, "-B", ROOT / "tools/selfhost/ssh.py", arch, "--image", image,
            "--server", server, "--output", output]
    if mirror is not None:
        args += ["--mirror", mirror]
    marker = None
    if terminal or hangup:
        interactive([*args, "--shell"], arch, stop=signal.SIGHUP if hangup else None)
    else:
        marker = os.urandom(16).hex()
        payload = os.urandom(65537)
        command = f'test ! -t 0 && test ! -t 1 && uname -m && cat && printf {marker} >&2 && exit 37'
        result = sp.run([*args, "--command", command], input=payload, capture_output=True, timeout=600)
        if (result.returncode != 37 or result.stdout != arch.encode() + b'\n' + payload
                or result.stderr != marker.encode()):
            raise RuntimeError(f"SSH stream mismatch: exit {result.returncode}, "
                               f"{len(result.stdout)} stdout bytes, {len(result.stderr)} stderr bytes")
    report = (output / "report.json").read_text()
    info = json.loads(report)
    if ((marker and marker in report) or info["arch"] != arch or info["server"] != server
            or info["offline"] != (mirror is not None) or "ssh_exit" in info
            or info["image"] != sha256((image / "glenda.img").read_bytes()).hexdigest()
            or list(output.iterdir()) != [output / "report.json"]):
        raise RuntimeError("SSH report or cleanup mismatch")
    if hangup:
        if info["status"] != "fail" or "remote_exit" in info or "cleanup" in info:
            raise RuntimeError("interrupted SSH incorrectly reported as successful")
        print(arch, server, info["version"], "SIGHUP restored terminal and removed temporary volume")
        return
    if (info["remote_exit"] != (23 if terminal else 37) or info["status"] != "pass" or info["fsck"] != 0
            or set(info["cleanup"]) != {"temporary_volume_removed", "guest_key_removed",
                                        "host_key_directory_removed", "guest_authorization_removed"}
            or not all(info["cleanup"].values())):
        raise RuntimeError("SSH exit status or cleanup mismatch")
    print(arch, server, info["version"], "PTY passed" if terminal else "65537 binary bytes, stderr and status passed")


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=("aarch64", "riscv64", "x86_64"))
    parser.add_argument("--image", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--mirror", type=Path)
    mode.add_argument("--openssh", action="store_true")
    session = parser.add_mutually_exclusive_group()
    session.add_argument("--terminal", action="store_true", help="test a real interactive PTY")
    session.add_argument("--hangup", action="store_true", help="interrupt an active PTY with SIGHUP")
    args = parser.parse_args()
    check(args.arch, args.image, args.output, args.mirror, "openssh" if args.openssh else "dropbear",
          terminal=args.terminal, hangup=args.hangup)
