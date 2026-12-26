#!/usr/bin/env python3
"""Provision the authenticated Alpine baseline and rolling test inputs once."""
import argparse
import json
from pathlib import Path
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
from rootfs import DEFAULT, KEY, TARGETS, VERSION, require, sha
from prepare_base import LOCK, HOST_SHA, require_baseline
ROOT = Path(__file__).resolve().parents[2]


def run(script, *args):
    subprocess.run([sys.executable, ROOT/script, *args], cwd=ROOT, check=True)


def prepare_network(arch, offline):
    # The N1 mirror is also needed by the power-loss and full-volume cases.
    # Keep only authenticated cache entries. Every real run creates a new CA.
    with tempfile.TemporaryDirectory(dir=DEFAULT) as tmp:
        run("tests/alpine/network/fixture.py", "prepare", arch, Path(tmp)/"n1",
            *(["--offline"] if offline else []))


def prepare(arch, offline):
    base = DEFAULT/arch
    options = ["--offline"] if offline else []
    if not base.exists():
        require(not offline, "Mini materials absent in cache for " + arch)
        run("tools/alpine/rootfs.py", arch)
    original = json.loads((base/"manifest.json").read_text())
    require(original["arch"] == arch and original["version"] == VERSION and
            original["base_sha256"] == sha(base/"base.ext4") and
            not (base/"base.ext4").stat().st_mode & 0o222, "changed Mini fixture")
    if not (base/"system.ext4").exists():
        run("tools/alpine/prepare_base.py", arch, *options)
    require_baseline(base/"system.ext4")
    info = json.loads((base/"system/manifest.json").read_text())
    require(info["arch"] == arch and info["version"] == VERSION and
            "VALIDSIG "+KEY in info["signature"] and info["native_sha256"] == HOST_SHA and
            info["sha256_packages"] == json.loads(LOCK.read_text())[arch] and
            info["initial_sha256"] == sha(base/"system.ext4"), "changed serial-login fixture")
    require((base/"system/credentials.json").stat().st_mode & 0o077 == 0, "unsafe credentials")
    prepare_network(arch, offline)
    # Rebuild the dynamic probe whenever the test job changes. Its own
    # sysroot builder reauthenticates Mini, musl-dev and the repository index.
    run("tests/alpine/probe/build.py", arch, *options)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--offline", action="store_true", help="use cached inputs only")
    parser.add_argument("arch", choices=TARGETS, nargs="+")
    args = parser.parse_args()
    for arch in args.arch:
        prepare(arch,args.offline)
