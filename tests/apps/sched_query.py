#!/usr/bin/env python3
"""Differential Linux scheduler queries plus the signed Alpine chrt utility."""
import argparse
from collections import Counter
import json
import os
from pathlib import Path
import re
import subprocess as sp
import tempfile

from events import build
from run import Guest, TRACE, command, digest, install, prepare_layer, require


def trial(arch, image, work):
    disk = work / "root.ext4"
    binary = build(arch, work, "sched_query")
    trace = work / "trace"
    trace.write_text("all\n")
    layer = prepare_layer(arch, disk, None, {"/query": binary, "/etc/glenda.trace": trace})
    apk = dict(versions={}, install={})
    with Guest(arch, work / "boot", disk, image=image) as g:
        launch = json.loads((g.directory / "launch.json").read_text())
        require(launch["image"] == digest(image / "glenda.img")
                and launch["layer"] == layer["initial_sha256"], "boot identity")
        command(g, "uname -m", arch)
        probe = command(g, "/query guest", "scheduler queries passed")
        require("Glenda hidden ESRCH setters ENOSYS" in probe.splitlines()
                and "SCHED_OTHER priority=0 interval_ns=10000000" in probe.splitlines(), "query mode")
        command(g, "/usr/local/bin/probe net", "GLENDA:PROBE PASS net")
        install(g, ["util-linux-misc"], apk)
        require(not apk["install"], "signed util-linux-misc")
        start = len(g.serial)
        policy = command(g, "chrt -p $$")
        limits = command(g, "chrt -m")
        require("current scheduling policy: SCHED_OTHER" in policy
                and "current scheduling priority: 0" in policy, "chrt policy")
        expected = dict(OTHER="0/0", FIFO="1/99", RR="1/99", BATCH="0/0",
                        IDLE="0/0", DEADLINE="0/0", EXT="0/0")
        rows = re.findall(r"^SCHED_(\w+) min/max priority\s*:\s*(\d+/\d+)$", limits, re.M)
        require(len(rows) == len(expected) and dict(rows) == expected, "chrt ranges")
        calls = Counter(int(m[2]) for m in TRACE.finditer(g.serial[start:]) if int(m[5], 16) < 100)
        ids = (315, 146, 147) if arch == "x86_64" else (275, 125, 126)
        counts = dict(zip(("getattr", "maximum", "minimum"), (calls[n] for n in ids)))
        require(counts["getattr"] and counts["minimum"] == counts["maximum"] == 7,
                "chrt syscall trace")
        command(g, "sync")
        g.expect("/ # ")
        g.send("exit 0")
        g.finish(90)
        require(b"GLENDA:FLUSH status=0" in g.serial and b"GLENDA:FAIL" not in g.serial
                and b"GLENDA:DENIED" not in g.serial, "shutdown")
    sp.run(["e2fsck", "-fn", disk], stdout=sp.DEVNULL, stderr=sp.PIPE, check=True)
    return dict(arch=arch, image=launch["image"], manifest=launch["manifest"], base=layer["source"],
                binary=digest(binary), index=apk["index"], versions=apk["versions"],
                chrt_success=counts, interval_ns=10000000, probe="passed", fsck=0)


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=("aarch64", "riscv64", "x86_64"))
    parser.add_argument("image", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        report = trial(args.arch, args.image.resolve(), Path(tmp))
    print(json.dumps(report, sort_keys=True))
