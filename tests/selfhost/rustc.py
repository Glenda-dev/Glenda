#!/usr/bin/env python3
"""Measure ARM64 guest rustc startup, object emission and compile plus execution."""

import argparse
from functools import partial
import json
from pathlib import Path
import re
import sys

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
sys.path[:0] = [str(HERE.parent / "alpine"), str(HERE.parents[1] / "tools/selfhost")]
from console import Guest, clean, digest, require  # noqa: E402
from run import command  # noqa: E402

BUILD = "rustc test.rs -o test && ./test"
VERSION = "rustc --version"
COMMANDS = [
    """cd /tmp; echo 'fn main(){println!("GLENDA_RUST_OK");}' >test.rs""",
    VERSION, VERSION, "rustc --emit=obj test.rs -o test.o",
    BUILD, BUILD, BUILD, "sha256sum test test.o",
]


def run(image, disk, output):
    require(disk.stat().st_size == 4 << 30, "expected a 4 GiB toolchain volume")
    builder = partial(command, memory_mib=12288, persist=False)
    with Guest("aarch64", output, disk, image, cmd_builder=builder) as guest:
        guest.expect("/ # ", 240)
        for prog in COMMANDS:
            guest.command(prog, 600)
            guest.expect("# ", 90)
        guest.send("exit")
        guest.finish(90)


def replay(directory):
    inputs = json.loads((directory / "input.json").read_bytes())
    launch = json.loads((directory / "launch.json").read_bytes())
    result = json.loads((directory / "result.json").read_bytes())
    serial = directory / "serial.log"
    raw = serial.read_bytes()
    require(result["returncode"] == 0 and result["serial"] == digest(serial), "invalid serial record")
    require(result["layer"] == launch["layer"] and launch["arch"] == "aarch64", "unexpected disk or ISA")
    require(b"GLENDA:ENVIRONMENT_REAPED" in raw and b"GLENDA:FLUSH status=0" in raw
            and b"GLENDA:FAIL" not in raw, "incomplete guest shutdown")
    require(len(inputs) == len(COMMANDS) + 1 and inputs[-1]["data"] == "exit\n", "wrong sample count")
    times = []
    versions = []
    for prog, row, nxt in zip(COMMANDS, inputs[:-1], inputs[1:], strict=True):
        # Repeated commands have distinct guest-generated status lines.
        tag = re.fullmatch(re.escape(prog + r"; printf '\n%s=%s\n' ") + r'(G_[a-f0-9]{10}) "\$\?"\n', row["data"])
        require(tag and 0 <= row["offset"] < nxt["offset"] <= len(raw), "unexpected command")
        text = clean(raw[row["offset"]:nxt["offset"]]).decode(errors="replace")
        require(re.findall("^" + tag[1] + r"=(\d+)$", text, re.M) == ["0"], "command failed")
        if prog == BUILD:
            require(text.splitlines().count("GLENDA_RUST_OK") == 1, "missing execution marker")
        if prog == VERSION:
            versions.extend(re.findall(r"^rustc [0-9].*$", text, re.M))
        require(nxt["ms"] > row["ms"], "invalid command interval")
        times.append(nxt["ms"] - row["ms"])
    require(len(versions) == 2 and versions[0] == versions[1], "inconsistent rustc versions")
    hashes = re.findall(r"^([a-f0-9]{64})  (test(?:\.o)?)$", text, re.M)
    require([name for _, name in hashes] == ["test", "test.o"], "missing artifact digest")
    print(json.dumps(dict(image=launch["image"], layer=launch["layer"], version=versions[0],
                          version_ms=times[1:3], object_ms=times[3], build_run_ms=times[4:7],
                          sha256={name: value for value, name in hashes})))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--image", type=Path)
    parser.add_argument("--disk", type=Path)
    parser.add_argument("--replay", action="store_true", help="verify a previous run without booting")
    args = parser.parse_args()
    if args.replay:
        if args.image or args.disk:
            parser.error("--replay takes only --output")
    elif args.image and args.disk:
        run(args.image.resolve(), args.disk.resolve(), args.output.resolve())
    else:
        parser.error("supply --image and --disk or --replay")
    replay(args.output)
