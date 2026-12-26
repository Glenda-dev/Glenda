#!/usr/bin/env python3
"""Replay raw file AIO through dynamic musl on Linux or a private Glenda volume."""
import argparse
from collections import Counter
import json
import os
from pathlib import Path
import platform
import subprocess as sp
import sys
import tempfile

sys.dont_write_bytecode = True
from events import build
from run import Guest, TARGET, TRACE, WORK, command, digest, prepare_layer, require
from console import PLATFORMS, check_fixture_fsck, clean, command_interval

MARKER = "file AIO PREAD PWRITE RESFD wait fork thread exec exit passed"
ARCHES = ("aarch64", "riscv64", "x86_64")
NAMES = ("io_setup", "io_destroy", "io_submit", "io_cancel", "io_getevents")


def evidence(arch, raw):
    numbers = (206, 207, 209, 210, 208) if arch == "x86_64" else (0, 1, 2, 3, 4)
    results = {n: Counter() for n in numbers}
    completed, releases = Counter(), Counter()
    dropped = set()
    waits = alarms = 0
    for m in TRACE.finditer(raw):
        nr = int(m[2])
        a, b, result = (int(m[k], 16) for k in (3, 4, 5))
        if result >= 2**63:
            result -= 2**64
        if nr in results:
            results[nr][result] += 1
        elif nr == 1004:
            raise RuntimeError("missed AIO notification")
        elif nr == 1005:
            require(a and a not in dropped and b == 0, "repeated or nonempty context")
            dropped.add(a)
            releases[result] += 1
        elif nr == 1006:
            require(a and a not in dropped, "completion after release")
            completed[b, result] += 1
        elif nr == 1013 and a == numbers[-1]:
            waits += 1
        elif nr == 1012 and a == 14:
            alarms += 1
    # An interrupted wait completes in the saved signal frame. Its partial
    # result or EINTR is checked by the probe, not a normal syscall return.
    require(list(results.values()) == [{0: 49, -11: 3, -22: 2}, {0: 1, -22: 3},
                                       {1: 6, -22: 2, -9: 1, -11: 1}, {-22: 1},
                                       {0: 4, 2: 2, -22: 2, 1: 1}], "AIO return codes")
    require(completed == {(1, 10): 1, (0, 10): 4, (1, -14): 1} and releases == {1: 32, 2: 16}
            and waits >= 3 and alarms == 2, "completion, release or interruption")
    return dict(calls={name: sum(results[n].values()) for name, n in zip(NAMES, numbers)},
                waits=waits, interrupted=alarms, exit_cleanup=releases[1], exec_cleanup=releases[2])


def replay(arch, root, image):
    boot = root / "boot"
    launch, result, inputs = (json.loads((boot / n).read_bytes())
                              for n in ("launch.json", "result.json", "input.json"))
    layer = json.loads((root / "root.ext4.json").read_bytes())
    raw = (boot / "serial.log").read_bytes()
    with tempfile.TemporaryDirectory() as tmp:
        binary = digest(build(arch, Path(tmp), "aio"))
    require(layer["arch"] == launch["arch"] == arch and launch["uefi"] == PLATFORMS[arch][1]
            and layer["source"] == digest(TARGET / "alpine" / arch / "system.ext4")
            and binary == digest(root / "aio") == layer["files"]["/aio"]["sha256"]
            and layer["initial_sha256"] == launch["layer"] and result["returncode"] == 0
            and launch["image"] == digest(image / "glenda.img")
            and launch["manifest"] == digest(image / "boot.index")
            and digest(root / "root.ext4") == result["layer"] and result["serial"] == digest(boot / "serial.log")
            and clean(raw) == (boot / "console.log").read_bytes(), "probe or boot identity")
    require(len(inputs) == 4 and inputs[-1]["data"] == "exit 0\n", "unexpected input")
    for i, cmd in enumerate(("uname -m", "/aio guest", "sync")):
        text, rc = command_interval(inputs, raw, cmd)
        require(inputs[i]["data"].startswith(cmd + ";") and rc[1] == "0", "failed command")
        if i < 2:
            require(text[:rc.start()].splitlines().count((arch, MARKER)[i]) == 1, "missing output")
    stats = evidence(arch, raw[inputs[1]["offset"]:inputs[2]["offset"]])
    for log in ("root.ext4.fsck.log", "fsck.log"):
        check_fixture_fsck((root / log).read_bytes(), arch)
    require(raw.count(b"GLENDA:ENVIRONMENT_REAPED") == 1 and b"GLENDA:FLUSH status=0" in raw
            and not any(b"GLENDA:" + k in raw for k in (b"FAIL", b"DENIED", b"BLOCK_ERROR", b"STOP_FAILED")),
            "shutdown")
    expected = dict(arch=arch, image=launch["image"], manifest=launch["manifest"],
                    base=layer["source"], binary=binary, calls=stats["calls"], fsck=0, status="pass")
    require(json.loads((root / "report.json").read_bytes()) == expected, "AIO report mismatch")
    return expected | stats | dict(serial=result["serial"], initial=launch["layer"], final=result["layer"])


def host():
    arch = platform.machine()
    require(arch in ARCHES, "unsupported Linux host")
    loader = TARGET / "alpine" / arch / "probe-sysroot/lib" / f"ld-musl-{arch}.so.1"
    with tempfile.TemporaryDirectory() as tmp:
        binary = build(arch, Path(tmp), "aio")
        out = sp.check_output([loader, binary, "host", loader], cwd=tmp, text=True, timeout=30)
        require(out.splitlines() == [MARKER], "host probe")
        print(json.dumps(dict(arch=arch, host="Linux", binary=digest(binary), status="pass")))


def check(arch, root, image):
    root.mkdir(parents=True, exist_ok=False)
    binary = build(arch, root, "aio")
    trace = root / "trace"
    trace.write_text("all\n")
    disk = root / "root.ext4"
    layer = prepare_layer(arch, disk, None, {"/aio": binary, "/etc/glenda.trace": trace})
    with Guest(arch, root / "boot", disk, image=image) as g:
        launch = json.loads((g.directory / "launch.json").read_text())
        require(launch["image"] == digest(image / "glenda.img")
                and launch["layer"] == layer["initial_sha256"], "boot identity")
        command(g, "uname -m", arch)
        start = len(g.serial)
        command(g, "/aio guest", MARKER)
        calls = evidence(arch, g.serial[start:])["calls"]
        command(g, "sync")
        g.expect("/ # ")
        g.send("exit 0")
        g.finish(90)
    require(b"GLENDA:FLUSH status=0" in g.serial and b"GLENDA:FAIL" not in g.serial
            and b"GLENDA:DENIED" not in g.serial, "shutdown")
    with (root / "fsck.log").open("wb") as log:
        sp.run(["e2fsck", "-fn", disk], stdout=log, stderr=sp.STDOUT, check=True,
               env=dict(os.environ, LC_ALL="C"))
    report = dict(arch=arch, image=launch["image"], manifest=launch["manifest"],
                  base=layer["source"], binary=digest(binary), calls=calls, fsck=0, status="pass")
    (root / "report.json").write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("label", nargs="?")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--host", action="store_true", help="run comparable cases on native Linux")
    mode.add_argument("--image", type=Path, help="directory containing glenda.img and boot.index")
    parser.add_argument("--arch", nargs="+", choices=ARCHES)
    parser.add_argument("--work", type=Path, default=WORK)
    parser.add_argument("--replay", action="store_true")
    args = parser.parse_args()
    if args.host:
        if args.label or args.arch or args.replay:
            parser.error("--host uses the native architecture and a temporary directory")
        host()
    else:
        if not args.label or not args.label.isalnum():
            parser.error("guest runs need an alphanumeric label")
        results = {}
        for arch in args.arch or ARCHES:
            folder = args.work.resolve() / args.label / arch
            if not args.replay:
                check(arch, folder, args.image.resolve())
            results[arch] = replay(arch, folder, args.image.resolve())
        print(json.dumps(results, indent=2))
