"""Shared evacuation evidence for controlled and natural returns."""
from pathlib import Path
import re
import subprocess as sp

from run import check, digest
from cycle import control  # noqa: E402
from receipts import drain  # noqa: E402

SOURCE = Path(__file__).with_name("cycle_load.c")


def parse(log, target, *, events=True, race=None):
    lines = log.read_text(errors="replace").splitlines()

    def one(prefix, pattern):
        hits = [s for s in lines if s.startswith(prefix)]
        check(len(hits) == 1, "expected one " + prefix)
        m = re.fullmatch(prefix + pattern, hits[0])
        check(m, "invalid " + prefix)
        return lines.index(hits[0]), *map(int, m.groups())

    if race is None:
        occupancy, outcome = "running=1 queued=1", "skipped=1 interrupted=1"
    else:
        occupancy, outcome = race
    begin, = one("GLENDA:DRAIN_BEGIN ", rf"cpu={target} issued=2 {occupancy}")
    end, full = one("GLENDA:DRAIN_END ",
                    rf"cpu={target} returned=2 {outcome} full=([12])")
    off, old = one("GLENDA:CYCLE_CLOSE ", rf"cpu={target} entries=(\d+) remaining=1")
    on, timer = one("GLENDA:CYCLE_OPEN ", rf"cpu={target} turns=128 timer_ticks=(\d+)")
    done, = one("SMP_CYCLE_LOAD ", "threads=6 steps=1152 futex=ok signal=ok tls=ok")
    exited, = one("GLENDA:TRACE t=1 a=1003 ", r"b=0x1 c=0x0 d=0x[0-9a-f]+")
    final, new, tick = one("GLENDA:CYCLE_END ", rf"cpu={target} entries=(\d+) turns=128 closing=0 timer_ticks=(\d+)")
    retired, = one("GLENDA:CPU_RETIRED ", "count=2")
    clean, = one("GLENDA:FLUSH ", "status=0")
    check(begin < end < off < on < done < exited < final < retired < clean, "cycle order")
    check(new > old > 0 and timer == tick > 0 and lines.count("GLENDA:ENVIRONMENT_REAPED") == 1,
          "missing post-cycle progress")
    if events:
        check(on < control(lines, target, False) < final, "control notification order")
    stats = drain(lines, {0, 1}, 2, 4)
    check(all(row["work_high"] == 2 for row in stats), "queues did not saturate")
    return dict(target=target, log=digest(log), full=full, before=old, after=new, queues=stats)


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


def witness(log, mode, cpu, binary, *, admission=True):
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
    if admission:
        allowed = all_rows("ADMISSION", r"grant=(\d+) allowed=([01])", 2)
        for (index, g, ok), frame in zip(allowed, frames):
            check(b < index < e and int(g) == frame["grant"], "swapped admission")
            frame["allowed"] = bool(int(ok))
            check(frame["allowed"] or (frame["trap"] == "skipped" and frame["after_seal"]),
                  "closed CPU ran user code")
        if int(queued):
            check(any(not f["allowed"] for f in frames), "queued permit escaped evacuation")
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
