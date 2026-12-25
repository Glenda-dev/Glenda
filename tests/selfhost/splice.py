#!/usr/bin/env python3
"""Trace and time Alpine Rust pipe copies, then validate raw splice behavior."""
import argparse
import json
from pathlib import Path
import re
from statistics import median

from range import ARCHES, TRACE, command_interval, digest, require, run, verify_boot


def commands(legacy, trace):
    return [("LD_LIBRARY_PATH=/ /rust"+(" trace" if trace else ""), "RUST_SPLICE_PASS"),
            ("/probe "+("legacy" if legacy else "new"), "SPLICE_PASS")]


def payload(arch, programs):
    return {"rust": programs/f"rust-{arch}", "libgcc_s.so.1": programs/f"gcc-{arch}.so"}


def replay(arch, image, programs, output, legacy, trace):
    launch, result, sent, inputs, raw = verify_boot(
        arch, image, programs, output, trace, "splice.c", payload)
    require(len(sent) == 3 and sent[-1]["data"] == "exit 0\n", "wrong commands")
    intervals = []
    for cmd, marker in commands(legacy, trace):
        interval, status = command_interval(sent, raw, cmd)
        text = interval[:status.start()]
        require(status[1] == "0" and text.splitlines().count(marker) == 1, "command failed")
        intervals.append(text)
    rust, probe = intervals
    cases = [] if legacy else ["errors", "offsets", "fault", "blocking", "cleanup", "mapped", "broken"]
    require(re.findall(r"^SPLICE_OK (\w+)$", probe, re.M) == cases, "bad differential cases")
    require(rust.splitlines().count(f"RUST_SPLICE_BEGIN {arch}") == 1, "wrong Rust client")
    samples = re.findall(r"^RUST_SPLICE (\d+) (\d+) 32 (\d+)$", rust, re.M)
    order = [] if trace else [(k, r) for k in range(8) for r in range(5)]
    require([(int(k), int(r)) for k, r, _ in samples] == order
            and all(int(n) > 0 for _, _, n in samples)
            and raw.count(b"RUST_SPLICE ") == len(order), "wrong samples")
    rows = []
    for k in range(0 if trace else 8):
        ns = [int(n) for key, _, n in samples if int(key) == k]
        rows.append(dict(total_ns=ns, median_us=median(ns)/32000))
    splice, read, write = (275, 0, 1) if arch == "x86_64" else (76, 63, 64)
    body = raw[sent[0]["offset"]:sent[1]["offset"]]
    body = body.split(b"RUST_SPLICE_BEGIN ", 1)[1].split(b"RUST_SPLICE_PASS", 1)[0]
    calls = [(int(m[2]), int(m[3], 16), int(m[5], 16))
             for m in TRACE.finditer(body)]
    copied = [(fd, n) for sc, fd, n in calls if sc == splice]
    expect = [(0, 2**64-38)] if legacy else [(0, 512), (0, 8192)] if trace else []
    require(copied == expect, "wrong splice path")
    reads = [n for sc, fd, n in calls if sc == read and fd == 0]
    require(reads == ([512]*(3+legacy)+[8192]*(3+legacy) if trace else []), "wrong stdin reads")
    if legacy and trace:
        i = calls.index((splice, 0, 2**64-38))
        require(calls[i+1] == (read, 0, 512) and calls[i+2] == (write, 4, 512), "bad fallback")
    waits = sum(int(m[2]) == 1013 and int(m[3], 16) == splice
                for m in TRACE.finditer(raw[sent[1]["offset"]:sent[2]["offset"]]))
    require(waits >= 2 if trace and not legacy else waits == 0, "wrong wait path")
    return dict(arch=arch, image=launch["image"], serial=result["serial"], inputs=inputs,
                fsck=digest(output/"fsck.log"), cases=cases, splice=copied, reads=reads,
                waits=waits, results=rows)


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("arch", choices=ARCHES)
    for arg in ("image", "programs", "output"):
        ap.add_argument("--"+arg, required=True, type=Path)
    for arg in ("legacy", "trace", "replay"):
        ap.add_argument("--"+arg, action="store_true")
    args = ap.parse_args()
    params = (args.arch, args.image.resolve(), args.programs.resolve(), args.output.resolve(),
              args.legacy, args.trace)
    if not args.replay:
        run(*params, source="splice.c", clients=payload, script=commands)
    print(json.dumps(replay(*params), indent=2))
