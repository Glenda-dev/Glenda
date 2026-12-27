#!/usr/bin/env python3
"""Observe both natural and asynchronous receipt orders. No retries."""
import argparse
import json
from pathlib import Path
import re
import subprocess as sp
import sys
import tempfile

sys.dont_write_bytecode = True
from cycle_load import BASE, MACHINES, SOURCE, build, check, digest, launch, parse  # noqa: E402

PROBE = SOURCE.with_name("cycle_probe.h")
MODES = ("compute", "short", "quick")


def variant(mode, target):
    source = SOURCE.read_text()
    head = f"#define TARGET {target}\n"
    if mode == "quick":
        return head + source
    # Keep the original quick window byte-for-byte replayable.
    window = """        if (cpu == TARGET && !atomic_load(&narrow))
            for (volatile unsigned j = 0; j < 1000000; j++) {}"""
    check(source.count(window) == 1, "load window changed")
    body = "if (syscall(SYS_gettid) != tid) _exit(26);"
    if mode == "compute":
        head += "#define _GNU_SOURCE\n" + PROBE.read_text()
        body = "if (!atomic_load(&narrow)) probe(cpu, tid);"
    return head + source.replace(window, "        " + body)


def bounds(binary):
    symbols = sp.check_output(["llvm-nm", "-S", binary], text=True)
    addr, size = re.findall(r"^(\w+) (\w+) T cycle_compute$", symbols, re.M).pop()
    return int(addr, 16), int(size, 16)


def witness(log, mode, cpu, binary):
    lines = log.read_text(errors="replace").splitlines()

    def all_rows(key, pattern, count=1):
        rows = [s for s in lines if s.startswith("GLENDA:DRAIN_" + key + " ")]
        check(len(rows) == count, f"wrong {key} count")
        out = []
        for row in rows:
            match = re.fullmatch(f"GLENDA:DRAIN_{key} cpu={cpu} " + pattern, row)
            check(match, "malformed " + row)
            out.append((lines.index(row), *match.groups()))
        return out

    (r, *request), = all_rows("REQUEST", r"grant=(\d+) tid=(\d+) first=(\d+) second=(\d+) begin=(\d+) seal=(\d+) request=(\d+) sent=([01]) hz=(\d+)")
    grant, tid, first, second, start, seal, send, sent, hz = map(int, request)
    (b, running, queued), = all_rows("BEGIN", r"issued=2 running=([01]) queued=([01])")
    (e, skipped, ipi), = all_rows("END", r"returned=2 skipped=([012]) interrupted=([012]) full=[12]")
    check(0 < seal <= send and hz > 0 and int(running) == int(bool(grant)), "invalid trigger")
    frames = []
    for index, t, g, kind, pc, d, end, closed in all_rows(
            "FRAME", r"tid=(\d+) grant=(\d+) trap=(ipi|timer|call|other|skipped) pc=(0x[0-9a-f]+) due=(\d+) end=(\d+) sealed=([01])", 2):
        t, g, d, end = map(int, (t, g, d, end))
        check(r < b < index < e and t and g and g & 255 == cpu and d, "bad frame")
        check((kind == "skipped") == (end == 0), "unentered frame")
        frames.append(dict(tid=t, grant=g, trap=kind, pc=int(pc, 16), due=d, end=end,
                           after_seal=bool(int(closed)), before_deadline=0 < end < d))
    for key in ("tid", "grant"):
        check(len({x[key] for x in frames}) == 2, "duplicate " + key)
    check(not grant or any(x["grant"] == grant for x in frames), "missing sampled execution")
    for count, name in ((skipped, "skipped"), (ipi, "ipi")):
        check(sum(x["trap"] == name for x in frames) == int(count), "invalid trap total")
    if mode == "compute":
        base, size = bounds(binary)
        check((running, queued, skipped, ipi) == ("1", "1", "1", "1"), "missing interruption")
        f = next(x for x in frames if x["trap"] == "ipi")
        check(f["tid"] == tid and f["grant"] == grant and 0 < first < second, "wrong handshake")
        check(sent and 0 < start < seal and send <= f["end"] and f["after_seal"]
              and send < f["due"] and base <= f["pc"] < base + size, "not interrupted in compute")
    else:
        check(not any((tid, first, second, start)), "unexpected witness")
    result = parse(log, cpu, race=(f"running={running} queued={queued}",
                                  f"skipped={skipped} interrupted={ipi}"))
    return dict(mode=mode, request=request, frames=frames, outcome=result)


def replay(out):
    meta = json.loads((out / "inputs.json").read_text())
    check(meta["arch"] in MACHINES and meta["source"] == digest(SOURCE)
          and meta["probe"] == digest(PROBE), "changed sources")
    check(len(list(out.glob("*.log"))) == 6, "trial count")
    rows = []
    for mode in MODES:
        for i in range(2):
            name = f"{mode}-{i}"
            binary = out / (name + ".elf")
            check(digest(binary) == meta["binaries"][name], "modified binary")
            rows.append(witness(out / (name + ".log"), mode, i, binary))
    return dict(inputs=meta, results=rows)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=MACHINES)
    parser.add_argument("--image", type=Path)
    parser.add_argument("--root", type=Path)
    parser.add_argument("--sysroot", type=Path)
    choice = parser.add_mutually_exclusive_group(required=True)
    choice.add_argument("--report", type=Path)
    choice.add_argument("--replay", type=Path)
    args = parser.parse_args()
    if args.replay:
        actual = json.dumps(replay(args.replay), indent=2) + "\n"
        check(actual == (args.replay / "summary.json").read_text(), "changed evidence")
        print(actual, end="")
        return
    if not (args.arch and args.image):
        parser.error("--arch and --image required")
    out = args.report
    out.mkdir(parents=True)
    root = args.root or BASE / args.arch / "base.ext4"
    sysroot = args.sysroot or BASE / args.arch / "probe-sysroot"
    meta = dict(arch=args.arch, image=digest(args.image), root=digest(root),
                source=digest(SOURCE), probe=digest(PROBE), binaries={})
    for mode in MODES:
        for i in range(2):
            name = f"{mode}-{i}"
            app = out / (name + ".elf")
            with tempfile.TemporaryDirectory() as td:
                src = Path(td) / "task.c"
                src.write_text(variant(mode, i))
                build(sysroot, app, args.arch, src)
            meta["binaries"][name] = digest(app)
            log = out / (name + ".log")
            pressure = "1" if mode == "quick" else mode
            launch(args.image, root, app, 2, log, args.arch, extra=(
                f"glenda.cpu.cycle={i}", f"glenda.cpu.cycle_pressure={pressure}",
                "glenda.smp.depth=2", "glenda.smp.batch=4"))
            print(name, flush=True)
    (out / "inputs.json").write_text(json.dumps(meta, indent=2) + "\n")
    (out / "summary.json").write_text(json.dumps(replay(out), indent=2) + "\n")


if __name__ == "__main__":
    main()
