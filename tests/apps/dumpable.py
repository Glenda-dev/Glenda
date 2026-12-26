#!/usr/bin/env python3
"""Check process-wide dump policy on dynamic musl binaries and replay the boots."""
import argparse
import json
import os
from pathlib import Path
import subprocess as sp
import tempfile

from events import build
from run import Guest, TRACE, command, digest, prepare_layer, require
from console import PLATFORMS, check_fixture_fsck, clean, command_interval

MARKER = "dumpable policy passed"


def run(arch, image, out):
    out.mkdir(parents=True)
    binary = build(arch, out, "dumpable")
    trace = out / "trace"
    trace.write_text("all\n")
    with tempfile.TemporaryDirectory() as tmp:
        disk = Path(tmp) / "root.ext4"
        layer = prepare_layer(arch, disk, None, {"/dumpable": binary, "/execute-only": binary,
                                                "/etc/glenda.trace": trace})
        with Guest(arch, out / "boot", disk, image=image) as g:
            command(g, "chmod 0111 /execute-only")
            command(g, "/dumpable guest", MARKER)
            command(g, "sync")
            g.expect("/ # ")
            g.send("exit 0")
            g.finish(90)
        with (out / "fsck.log").open("xb") as log:
            sp.run(["e2fsck", "-fn", disk], check=True, stdout=log, stderr=sp.STDOUT,
                   env=dict(os.environ, LC_ALL="C"))
        record = dict(initial=layer["initial_sha256"], final=digest(disk), fsck=digest(out / "fsck.log"))
        (out / "layer.json").write_text(json.dumps(record) + "\n")


def replay(arch, image, out):
    with tempfile.TemporaryDirectory() as tmp:
        program = digest(build(arch, Path(tmp), "dumpable"))
    require(program == digest(out / "dumpable"), "changed program")
    root = out / "boot"
    layer = json.loads((out / "layer.json").read_bytes())
    launch, result, inputs = (json.loads((root / name).read_bytes())
                              for name in ("launch.json", "result.json", "input.json"))
    raw = (root / "serial.log").read_bytes()
    require(launch["arch"] == arch and launch["uefi"] == PLATFORMS[arch][1]
            and launch["image"] == digest(image / "glenda.img")
            and launch["manifest"] == digest(image / "boot.index")
            and launch["layer"] == layer["initial"] and result["layer"] == layer["final"]
            and result["serial"] == digest(root / "serial.log") and result["returncode"] == 0
            and clean(raw) == (root / "console.log").read_bytes(), "boot identity")
    require(len(inputs) == 4 and inputs[-1]["data"] == "exit 0\n", "unexpected commands")
    for i, cmd in enumerate(("chmod 0111 /execute-only", "/dumpable guest", "sync")):
        text, status = command_interval(inputs, raw, cmd)
        require(inputs[i]["data"].startswith(cmd + ";") and status[1] == "0", "command failed")
        if i == 1:
            require(text[:status.start()].splitlines().count(MARKER) == 1, "missing probe result")
    nr = 157 if arch == "x86_64" else 167
    calls = [(int(m[3], 16), int(m[4], 16), int(m[5], 16))
             for m in TRACE.finditer(raw, inputs[1]["offset"], inputs[2]["offset"]) if int(m[2]) == nr]
    gets = [r for op, _, r in calls if op == 3]
    sets = [(v, r) for op, v, r in calls if op == 4]
    invalid = [2, 1 << 32, 2**64 - 1]
    require(set(gets) == {0, 1} and (0, 0) in sets and (1, 0) in sets
            and [(v, r) for v, r in sets if r] == [(v, 2**64 - 22) for v in invalid],
            "missing policy transitions or wrong return codes")
    check_fixture_fsck((out / "fsck.log").read_bytes(), arch)
    require(digest(out / "fsck.log") == layer["fsck"] and raw.count(b"GLENDA:ENVIRONMENT_REAPED") == 1
            and b"GLENDA:FLUSH status=0" in raw and not any(b"GLENDA:" + key in raw
                    for key in (b"FAIL", b"DENIED", b"BLOCK_ERROR", b"STOP_FAILED")), "shutdown")
    return dict(arch=arch, image=launch["image"], manifest=launch["manifest"], program=program,
                serial=result["serial"], layers=layer, get=len(gets), set_success=sets.count((0, 0))
                + sets.count((1, 0)), invalid_rejected=len(invalid), status="pass")


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=("aarch64", "riscv64", "x86_64"))
    parser.add_argument("--image", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--replay", action="store_true")
    args = parser.parse_args()
    args.image = args.image.resolve()
    args.output = args.output.resolve()
    if not args.replay:
        run(args.arch, args.image, args.output)
    print(json.dumps(replay(args.arch, args.image, args.output), indent=2))
