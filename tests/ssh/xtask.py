#!/usr/bin/env python3
"""Exercise the offline cargo xtask SSH entry point in a real terminal."""
import argparse
import json
import os
from pathlib import Path
import subprocess

from cli_summary import ARCHES, CLEANUP, SERVERS, digest, exact, require, unique
from drive_pty import interactive

ROOT = Path(__file__).resolve().parents[2]
TARGET = ROOT / "target"


def run(arch, out):
    base = TARGET / "apps-work"
    preset = arch + "-linux"
    command = ["cargo", "xtask", "--offline", "--config", preset]
    # Keep compilation progress outside the PTY. The normal run command
    # must still assemble and boot the selected single-architecture disk.
    with (out / (arch + ".log")).open("xb") as log:
        subprocess.run([*command, "image"], check=True, stdout=log, stderr=subprocess.STDOUT)
    image = TARGET / "image" / ("glenda-" + arch + "-alpine") / "release" / arch
    fixture = TARGET / "alpine" / arch / "system.ext4"
    before = digest(fixture)
    existing = set(base.glob("ssh-" + arch + "-*"))
    interactive([*command, "run", "--disk", "target/alpine", "--ssh"], arch)
    directory, = set(base.glob("ssh-" + arch + "-*")) - existing
    report = directory / "report.json"
    require(not directory.is_symlink() and not report.is_symlink()
            and list(directory.iterdir()) == [report], "unclean session")
    data = json.loads(report.read_bytes(), object_pairs_hook=unique)
    port = data.pop("port")
    require(type(port) is int and 0 < port < 65536, "invalid loopback listener")
    package, version = SERVERS["dropbear"]
    expected = dict(arch=arch, server="dropbear", package=package, version=version,
                    image=digest(image / "glenda.img"), manifest=digest(image / "boot.index"),
                    source=before, bind="127.0.0.1", offline=True, enosys=[], status="pass",
                    remote_exit=23, fsck=0, cleanup=dict.fromkeys(CLEANUP, True))
    exact(data, expected)
    require(before == digest(fixture), "changed root fixture")
    return dict(**expected, report_sha256=digest(report), terminal_restored=True)


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    out = args.output.resolve()
    out.mkdir(parents=True)
    os.chdir(ROOT)
    runs = []
    for isa in ARCHES:
        runs.append(run(isa, out))
        print(isa, "offline SSH PTY passed", flush=True)
    (out / "summary.json").write_text(json.dumps(runs, indent=2) + "\n")
