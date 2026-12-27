#!/usr/bin/env python3
"""Recheck every Go SMP receipt and reject changes to the measured computation."""
import argparse
import json
from pathlib import Path
import re
import sys

sys.dont_write_bytecode = True
from smp import PLATFORMS, check, inspect, replay, sha  # noqa: E402


def changes(text, n):
    def update(prefix, pattern, fmt):
        rows = text.splitlines()
        for i, row in enumerate(rows):
            if row.startswith(prefix):
                rows[i], count = re.subn(pattern, fmt, row, count=1)
                check(count == 1 and rows[i] != row, "mutation failed")
                return "\n".join(rows)
        raise RuntimeError("no " + prefix)

    def inc(match):
        return str(int(match.group()) + 1)

    def drop(prefix):
        return "\n".join(row for row in text.splitlines() if not row.startswith(prefix))

    yield "missing init", drop("GLENDA:NATIVE machine=")
    yield "missing exit", drop("GLENDA:NATIVE EXIT ")
    yield "duplicate exit", text + "\nGLENDA:NATIVE EXIT status=0 requests=2\n"
    yield "panic", text + "\npanic: later failure\n"
    yield "runtime CPUs", update("GO_CPU ", r"(?<=ncpu=)\d+", inc)
    yield "firmware CPUs", update("GLENDA:CPU_INFO ", r"(?<=total=)\d+", inc)
    yield "work", update("GO_SMP ", r"(?<=work=)\d+", inc)
    yield "carrier", update("GO_RUN ", r"(?<=tid=)\d+", inc)
    yield "calculation", update("GO_RUN ", r"(?<=digest=)\d+", inc)
    yield "gate", update("GO_RUN ", r"(?<=gate=)\d+", inc)
    yield "preparation", drop("GLENDA:THREAD prepared ")
    yield "start", drop("GLENDA:THREAD started ")
    if n == 1:
        yield "uniprocessor overlap", text + "\nGLENDA:NATIVE_SPANS count=1\n"
        return
    yield "lost intervals", drop("GLENDA:NATIVE_SPAN ")
    yield "wrong service count", update("GLENDA:NATIVE_GATE ", r"(?<=requests=)\d+", inc)
    yield "clock counter", update("GLENDA:NATIVE_CLOCK ", r"(?<=attempts=)\d+", inc)
    yield "wrong ticks", update("GLENDA:NATIVE_SMP ", r"(?<=overlap=)\d+", inc)
    yield "unavailable cpu", update("GLENDA:NATIVE_SPAN ", r"(?<=cpu=)\d+", str(n))
    yield "clock conversion", update("GLENDA:NATIVE_SPAN ", r"(?<=end_ns=)\d+", inc)
    # Keep both digests, the same two carriers and the elapsed durations.
    # The new windows intersect one another but miss all kernel execution.
    def after_run(m):
        return m[1] + str(int(m[2]) + 10**15)
    yield "no shared compute interval", "\n".join(
        re.sub(r"(begin=|end=)(\d+)", after_run, line) if line.startswith("GO_RUN ") else line
        for line in text.splitlines())


def verify(folder, matrix):
    summary = replay(folder)
    original = folder / "summary.json"
    check(original.read_text() == json.dumps(summary, indent=2) + "\n", "changed summary")
    inputs = summary["inputs"]
    if matrix:
        check(set(inputs["arches"]) == set(PLATFORMS) and set(inputs["cpus"]) == {1, 2, 4, 8}
              and set(inputs["clock"]) == {"local", "gate"}, "incomplete matrix")
    check(set(inputs["firmware"]) == set(inputs["qemu"]) == set(inputs["arches"]),
          "incomplete platform provenance")
    for arch in inputs["arches"]:
        firmware = inputs["firmware"][arch]
        check(firmware and all(re.fullmatch("[a-f0-9]{64}", v) for v in firmware)
              and inputs["qemu"][arch].startswith("QEMU emulator version "), "bad platform identity")
    rejected = 0
    rows = []
    for r in summary["runs"]:
        raw = (folder / r["name"]).read_text(errors="replace")
        for kind, candidate in changes(raw, r["cpus"]):
            try:
                inspect(candidate, r["arch"], r["cpus"], r["clock"])
            except RuntimeError:
                rejected += 1
                continue
            raise RuntimeError(f"{r['name']} accepted {kind}")
        row = {k: r[k] for k in ("arch", "cpus", "clock", "carriers", "workers", "requests", "elapsed_ns")}
        if r["cpus"] != 1:
            row.update({k: r[k] for k in ("overlap_ns", "cpus_in_pair", "frequency", "busy", "full", "read_clock")})
        rows.append(row)
    return dict(inputs=inputs, summary=sha(original), rejected=rejected, runs=rows)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--matrix", action="store_true")
    parser.add_argument("report", type=Path)
    opts = parser.parse_args()
    print(json.dumps(verify(opts.report, opts.matrix), indent=2))
