"""Verify and boot the signed go-receive ESP sequentially on all three ISAs."""
import argparse
import hashlib
import json
import re
from pathlib import Path
import struct
import subprocess
import sys
import tempfile
import time

from media import PLATFORMS, TARGET, check, firmware, media_arches, read

# The diagnostic compiler and assembly bridges have three target ABIs.
# The Linux system image can independently include LoongArch64.
DIAGNOSTIC_ARCHES = frozenset(("aarch64", "riscv64", "x86_64"))

LEGACY = (
    "GLENDA:GO_RUNTIME_CHECK", "GLENDA:APPROVED",
    "GLENDA:GO_IMMEDIATE result=42", "GLENDA:GO_SUSPEND frames=2 unload=busy",
    "GLENDA:GO_RESUSPEND roots=1", "GLENDA:GO_RETURN result=42 release=1",
    "GLENDA:GO_DRAIN", "GLENDA:MODULE go-receive", "GLENDA:UNLOAD go-receive",
    "GLENDA:USER_REPLY", "GLENDA:USER_CANCEL", "GLENDA:USER", "GLENDA:PASS",
)


VERSION = 21
SCHEMA = f"glenda-go-runtime-v{VERSION}"
RETIRE = re.compile(r"GLENDA:GO_RETIRE generation=([0-9]+) tables=([0-9]+) scrubbed=([0-9]+)")
TRANSFER = "GLENDA:GO_TRANSFER tasks=2 stacks=2 guards=3 tls=2 replies=1 ack=1"
METRIC = re.compile(r"GLENDA:GO_METRIC (immediate|suspend|gc|repark|wave) n=1000 ticks=([0-9]+)"
                    r" p50=([0-9]+) p99=([0-9]+) p999=([0-9]+) max=([0-9]+)")


def generation(number):
    stale = ("GLENDA:GO_STALE wait=1 resume=1 heap=1",) if number > 1 else ()
    return ((f"GLENDA:GO_GENERATION {number}", "GLENDA:GO_METRIC immediate",
             "GLENDA:GO_METRIC suspend", LEGACY[2]) + stale +
            (LEGACY[3], "GLENDA:GO_METRIC gc", LEGACY[4], TRANSFER, LEGACY[5],
             "GLENDA:GO_GC shadow=2 parked=1 resuspended=0 drained=2 reuse=1") + LEGACY[6:9])


V3 = LEGACY[:2] + ("GLENDA:GO_ID",) + generation(1) + generation(2) + LEGACY[9:]


V2 = tuple(line for line in V3 if line != TRANSFER)


def reload_events():
    yield from V3[:3]
    for number in range(1, 17):
        for line in generation(number):
            if line == LEGACY[8]:
                yield f"GLENDA:GO_RETIRE generation={number}"
            if number <= 2 or not line.startswith("GLENDA:GO_METRIC"):
                yield line
    yield from LEGACY[9:]


V4 = tuple(reload_events())
NATIVE = tuple(f"GLENDA:NATIVE_{mode} tls=1 drained=1" for mode in ("EXIT", "REVOKE", "EXPIRE"))
V5 = V4[:3] + NATIVE + V4[3:]
HANDOFF = ("GLENDA:NATIVE_PARK frames=2 roots=1 gc=2 drained=1",
           "GLENDA:NATIVE_RESUME threads=2 tls=2 progress=1 repark=1 result=42 replies=1 ack=1")
V6 = V4[:3] + NATIVE + HANDOFF + V4[3:]
OWNER = ("GLENDA:NATIVE_STOP saved=1 ticket=1 roots=1",
         "GLENDA:NATIVE_OWNER resumed=1 tls=1 replies=1 ack=1 drained=2")
SLICE = re.compile(r"(GLENDA:NATIVE_SLICE principal=([0-9]+) seq=([0-9]+)) run_ns=([0-9]+) wall_ns=([0-9]+)")
SLICES = tuple(f"GLENDA:NATIVE_SLICE principal={principal} seq={seq}" for principal, seq in
               ((16387, 5), (16388, 5), (16389, 5), (16390, 5), (16389, 9)))
V7 = V4[:3] + NATIVE + (SLICES[0], HANDOFF[0], SLICES[1], HANDOFF[1], SLICES[2],
                            OWNER[0], SLICES[3], SLICES[4], OWNER[1]) + V4[3:]
DISPATCH = tuple(f"GLENDA:NATIVE_SLICE principal={principal} seq={seq}"
                 for seq in (5, 9) for principal in (16392, 16391)) + (
    "GLENDA:NATIVE_DISPATCH binding=1 threads=2 receive=1 reply=1 collect=1 result=53",)
V8 = V7[:V7.index(OWNER[1])+1] + DISPATCH + V4[3:]


def dispatch_round(seq, event):
    # B posts, A submits, B processes the request, A retires its Go wait.
    return (f"GLENDA:NATIVE_SLICE principal=16392 seq={seq}",
            f"GLENDA:NATIVE_SLICE principal=16391 seq={seq}",
            f"GLENDA:NATIVE_SLICE principal=16392 seq={seq+4}", event,
            f"GLENDA:NATIVE_SLICE principal=16391 seq={seq+4}")


V9_SUMMARY = "GLENDA:NATIVE_DISPATCH binding=1 threads=2 receive=2 reply=2 collect=3 cancel=1 pins=0"
V9 = (V7[:V7.index(OWNER[1])+1]
           + dispatch_round(5, "GLENDA:NATIVE_LATE wait=2 enqueue=1 result=53")
           + dispatch_round(13, "GLENDA:NATIVE_CANCEL wait=4 ack=1 claim=0 resume=0")
           + dispatch_round(21, "GLENDA:NATIVE_EARLY wait=6 enqueue=0 reuse=2 stale=1 result=59")
           + (V9_SUMMARY,)
           + V4[3:])
PICK = re.compile(r"GLENDA:NATIVE_PICK round=([0-4]) cursor=([0-9]{1,5}) tasks=([0-9]+),([0-9]+)"
                  r" pages=([0-9]+),([0-9]+) task=([0-9]+) page=([0-9]+)")
SCAN = "GLENDA:NATIVE_SLICE principal=scan seq=5"
POLICY = tuple(f"GLENDA:NATIVE_SLICE principal=16393 seq={5+4*i}" for i in range(5))
DECISION = tuple(f"GLENDA:NATIVE_PICK round={i}" for i in range(5))
V10 = V9[:V9.index(SLICES[0])] + (
    POLICY[0], DECISION[0], SLICES[0], HANDOFF[0],
    "GLENDA:NATIVE_PAUSE ordinary=0 cache=0 frames=2 roots=1",
    POLICY[1], DECISION[1], SCAN, POLICY[2], DECISION[2], SCAN,
    POLICY[3], DECISION[3], POLICY[4], DECISION[4], SLICES[1], HANDOFF[1],
    "GLENDA:NATIVE_RESCUE scans=2 pages=3 exhausted=2 ordinary=denied stale=denied scrubbed=3",
) + V9[V9.index(SLICES[2]):]
BIND = "GLENDA:ENTRY_BIND id=1073741968 cpu=0 ns=2000000 period=10000000 refs=1 duplicate=busy ordinary=denied"
RELEASE = "GLENDA:ENTRY_RELEASE id=1073741968 live=0 stale=denied"
ENTRY = tuple(f"GLENDA:ENTRY_SLICE seq={5+4*i}" for i in range(5))
CLOCK = re.compile(r"GLENDA:ENTRY_SLICE seq=(\d+) due=(\d+) start=(\d+) end=(\d+) ready=(\d+) expires=(\d+)"
                   r" charged=(\d+) hz=(\d+) irq=(\d+) denied=(\d+) reject=(\d+) next=(\d+) retry=(\d+)", re.ASCII)
V11 = tuple(item for marker in V10 for item in (
    ((BIND,) if marker == POLICY[0] else ())
    + ((ENTRY[POLICY.index(marker)],) if marker in POLICY else ())
    + (marker,) + ((RELEASE,) if marker == POLICY[-1] else ())
))
TICKETS = ("GLENDA:ENTRY_FULL", "GLENDA:ENTRY_PENDING", "GLENDA:ENTRY_FINISH")
FULL = re.compile(r"GLENDA:ENTRY_FULL slots=256 last=([1-9][0-9]{0,19}) remove=no_resource consumed=256")
PENDING = re.compile(r"GLENDA:ENTRY_PENDING id=1073741968 ticket=([1-9][0-9]{0,19}) revoke=([1-9][0-9]{0,19})"
                     r" sole=busy bound=busy claim=denied wait=timeout")
FINISH = re.compile(r"GLENDA:ENTRY_FINISH ticket=([1-9][0-9]{0,19}) polls=2 finish=1 mixed=drained old=stale")
V12 = V11[:V11.index(RELEASE)] + TICKETS + V11[V11.index(RELEASE):]
WAIT_RUN = tuple(f"GLENDA:NATIVE_SLICE principal={p} seq={s}" for p,s in
                 ((16396,5),(16396,9),(16396,13),(16397,5)))
WAKE = tuple(f"GLENDA:PROGRESS_WAIT reason={name}" for name in ("timeout","complete","revoked"))
DONE = "GLENDA:PROGRESS_DONE slept=1 ready=1 revoked=1 resumed=2 stale=denied finish=1"
WAIT = re.compile(r"GLENDA:(PROGRESS|NOTIFY)_WAIT principal=(\d+) blocked=(\d+) ticket=(\d+) armed=(\d+)"
                  r" until=(\d+) wake=(\d+) cutoff=(\d+) idle=(\d+) fired=(\d+) reason=(timeout|complete|signal|revoked)"
                  r" ticks=(\d+) hz=(\d+)", re.ASCII)
V13 = V12[:V12.index(BIND)] + (WAIT_RUN[0], WAKE[0], WAIT_RUN[1], WAKE[1], WAIT_RUN[2],
                                    WAIT_RUN[3], WAKE[2], DONE) + V12[V12.index(BIND):]
WATCH = tuple(f"GLENDA:WATCH_EDGE principal={p} blocked={epoch} bits={bits} seq={seq}"
              for p, epoch, bits, seq in ((16396,6,0,1),(16396,10,4,2),(16397,6,0,1)))
WATCH_EXIT = ("GLENDA:WATCH_EXIT principal=16396 bits=0 seq=4",
              "GLENDA:WATCH_EXIT principal=16397 bits=0 seq=1")
EDGE = re.compile(r"GLENDA:WATCH_EDGE principal=(\d+) blocked=(\d+) ticket=(\d+) oid=(\d+) bits=(\d+) seq=(\d+)", re.ASCII)
V14 = V13[:V13.index(WAIT_RUN[0])] + (
    WAIT_RUN[0], WAKE[0], WATCH[0], WAIT_RUN[1], WAKE[1], WATCH[1], WATCH_EXIT[0],
    WAIT_RUN[2], WAIT_RUN[3], WAKE[2], WATCH[2], WATCH_EXIT[1],
) + V13[V13.index(DONE):]
NOTIFY_RUN = tuple(f"GLENDA:NATIVE_SLICE principal={p} seq={s}" for p, s in
                   ((16398, 5), (16398, 9), (16398, 13), (16399, 5)))
NOTIFY_WAKE = tuple(f"GLENDA:NOTIFY_WAIT reason={reason}" for reason in ("timeout", "signal", "revoked"))
NOTIFY_EDGE = (
    "GLENDA:NOTIFY_EDGE principal=16398 blocked=6 bits=0 seq=1 status=-12 matched=0 observed=0",
    "GLENDA:NOTIFY_EDGE principal=16398 blocked=10 bits=0 seq=2 status=0 matched=4 observed=2",
    "GLENDA:NOTIFY_EDGE principal=16399 blocked=6 bits=0 seq=1 status=-6 matched=0 observed=0",
)
NOTIFY_RE = re.compile(r"GLENDA:NOTIFY_EDGE principal=(\d+) blocked=(\d+) ticket=(\d+) oid=(\d+)"
                       r" bits=(\d+) seq=(\d+) status=(-?\d+) matched=(\d+) observed=(\d+)", re.ASCII)
V15 = V14[:V14.index(BIND)] + (
    NOTIFY_RUN[0], NOTIFY_WAKE[0], NOTIFY_EDGE[0], NOTIFY_RUN[1], NOTIFY_WAKE[1], NOTIFY_EDGE[1],
    "GLENDA:NOTIFY_EXIT principal=16398 bits=0 seq=2 pins=0", NOTIFY_RUN[2],
    NOTIFY_RUN[3], NOTIFY_WAKE[2], NOTIFY_EDGE[2],
    "GLENDA:NOTIFY_EXIT principal=16399 bits=0 seq=1 pins=0",
    "GLENDA:NOTIFY_DONE slept=1 signalled=1 revoked=1 resumed=2 stale=denied finish=1",
) + V14[V14.index(BIND):]
# B pauses with the claimed input. A retires the Go wait before B replies.
# The sender runtime consumes only the cleanup notification on its last turn.
ABANDON = dispatch_round(29, "GLENDA:NATIVE_ABANDON wait=8 claim=1 roots=0 resume=0") + (
    "GLENDA:NATIVE_SLICE principal=16392 seq=37",
    "GLENDA:NATIVE_DISCARD wait=8 reply=1 collect=1 stale=1 resume=0",
    "GLENDA:NATIVE_SLICE principal=16391 seq=37",
    "GLENDA:NATIVE_DISPATCH binding=1 threads=2 receive=3 reply=3 collect=4 cancel=1 abandon=1 pins=0",
)
V16 = V15[:V15.index(V9_SUMMARY)] + ABANDON + V15[V15.index(V9_SUMMARY)+1:]
# All five waits run on A's existing final permit, after the late reply is discarded.
SELECT = (
    "GLENDA:NATIVE_SELECT wait=12 winner=send index=1 value=31 result=42",
    "GLENDA:NATIVE_SELECT wait=14 winner=timer index=2 resume=0",
    "GLENDA:NATIVE_SELECT wait=16 winner=cancel index=3 resume=0",
    "GLENDA:NATIVE_SELECT wait=18 winner=buffer index=1 value=37 result=48",
    "GLENDA:NATIVE_SELECT wait=20 winner=closed index=1 value=0 result=11",
    "GLENDA:NATIVE_SELECTED registrations=20 wakes=5 resumed=3 retired=2 roots=0 stale=denied",
)
FINAL_SENDER = V16.index("GLENDA:NATIVE_SLICE principal=16391 seq=37")
V17 = V16[:FINAL_SENDER] + SELECT + V16[FINAL_SENDER:]
MARK = tuple(f"GLENDA:GO_MARK generation={n} roots=1 born_black=1 new_gray=1 old_gray=1 "
             "steps=2 cleared=2 swept=0 kept=4 reclaimed=2 stale=2" for n in range(1, 17))


def marked_events():
    # Each second suspension leaves one verified pair for the owner to trace.
    marks = iter(MARK)
    for event in V17:
        yield event
        if event == LEGACY[4]:
            yield next(marks)


V18 = tuple(marked_events())
PINS = tuple(f"GLENDA:GO_PINS generation={n} bytes=32 pointer_bytes=32 bitmap=9 "
             "replay_reject=1 admission_reject=3 "
             f"busy={'reader' if n % 2 else 'callback'} released_reject=4 previous_reject={4 if n > 1 else 0}"
             for n in range(1, 17))


def pinned_events():
    pins = iter(PINS)
    for event in V18:
        yield event
        if event == LEGACY[5]:
            yield next(pins)


V19 = tuple(pinned_events())
# Per-G sizes are checked against the LP64 Rust layout used by this diagnostic.
# The frame pair and outstanding ticket are separate from the task table.
LOAD = tuple(f"GLENDA:GO_LOAD {kind} generation={generation} width={width} "
             f"task_bytes=104 frame_bytes=64 ticket_bytes=64 roots={width*1000} "
             f"allocated={width*1000} reparks={reparks} released={width*1000}"
             for generation in (1, 2) for kind, width, reparks in (("repark", 1, 8000), ("wave", 16, 0)))


def loaded_events():
    loads = iter(LOAD)
    for event in V19:
        yield event
        if event == "GLENDA:GO_METRIC suspend":
            for kind in ("repark", "wave"):
                yield "GLENDA:GO_METRIC " + kind
                yield next(loads)


V20 = tuple(loaded_events())
KHANDLE = ("GLENDA:NATIVE_KHANDLE owners=2 copies=2 restricted=1 evicted=1 closed=1 "
           "reused=1 foreign=denied independent=1 drained=1")
OWNER_END = V20.index(OWNER[1]) + 1
MARKERS = V20[:OWNER_END] + (KHANDLE,) + V20[OWNER_END:]
EVENTS = {1: LEGACY, 2: V2, 3: V3, 4: V4, 5: V5, 6: V6, 7: V7, 8: V8, 9: V9, 10: V10,
          11: V11, 12: V12, 13: V13, 14: V14, 15: V15, 16: V16, 17: V17, 18: V18, 19: V19,
          20: V20, 21: MARKERS}


def progress(line, previous, clock, owner):
    match = WAIT.fullmatch(line)
    check(match and previous, "missing wait accounting")
    kind, reason = match[1], match[11]
    values = tuple(map(int, match.groups()[1:10] + match.groups()[11:]))
    principal, epoch, ticket, armed, until, wake, cutoff, idle, fired, ticks, hz = values
    completion = reason in ("complete", "signal")
    check((kind == "NOTIFY") == (principal in (16398, 16399)), "wrong blocking method")
    check(max(values) < 2**64 and ticket > 0 and hz > 0 and clock in (None, hz), "wait identity")
    check(previous[:3] == (principal, epoch-1, ticks*1_000_000_000//hz), "wait charge or generation")
    limit = cutoff*1_000_000_000//hz
    check(0 < armed <= wake < limit <= armed+250_000_000, "wait wall deadline")
    check(armed < until <= armed + (100_000_000 if completion else 40_000_000),
          "not a future wait")
    if reason == "timeout":
        check(armed <= idle*1_000_000_000//hz < until <= fired*1_000_000_000//hz <= wake,
              "missing idle interval or early wake")
    else:
        check(idle == fired == 0 and wake < until, "unexpected timer or late completion")
    if completion:
        check(owner is not None and owner[:3] == (principal,ticket,cutoff) and
              owner[3] <= armed and owner[3]+previous[3] <= wake,
              "different waiting subject or renewed deadline")
    return hz, (principal,ticket,cutoff,wake), f"GLENDA:{kind}_WAIT reason={reason}"


def reservation(line, previous, clock, phase):
    match = CLOCK.fullmatch(line)
    check(match is not None, "invalid reserve record")
    values = tuple(map(int, match.groups()))
    seq, due, start, end, ready, expires, charged, hz, irq, denied, reject, boundary, retry = values
    check(max(values) < 2**64 and hz >= 1000 and hz % 100 == 0 and clock in (None, hz), "invalid reserve clock")
    check(0 < previous <= due <= start < end <= ready < expires and
          (expires-ready)*1000 <= hz+999 and 0 < charged <= end-start,
          "overlap, reset or inflated first-subject credit")
    period = hz // 100
    check(irq <= charged and denied <= 1 + (end-start)//period, "impossible reserve counts")
    if denied:
        check(phase in (None, boundary % period), "shifted reserve period")
        phase = boundary % period
        check(start <= reject < boundary <= retry <= end and
              (boundary-reject)*100 <= hz and (retry-reject) <= end-start-charged,
              "invalid reserve replenishment")
    else:
        check(reject == boundary == retry == 0, "spurious reserve denial")
    if seq == 9:
        check(irq > 0 and denied > 0 and charged >= hz//500, "no in-pause exhaustion interrupt")
    return expires, hz, phase, (seq, charged*1_000_000_000//hz)


def decision(line, tasks, pages):
    match = PICK.fullmatch(line)
    check(match is not None, "invalid policy evidence")
    step, cursor, a, b, x, y, thread, page = map(int, match.groups())
    check(cursor <= 65535, "invalid policy cursor")
    # Recompute the reviewed integer tie-break from the actual candidate
    # sets. The ordinary ready thread cannot win during the pause.
    expected = [(16387, 0, 1, 0), (16394, 16395, 2, 3),
                (tasks[0] or 16388, tasks[1] or 16388, *pages),
                (16388, 0, 0, 0), (16388, 0, 0, 0)][step]
    check((a, b, x, y) == expected, "stale policy candidates")
    ready = (v for v in (a, b) if v and not (v == 16388 and step < 4))
    free = (v for v in (x, y) if v)
    def choose(offers):
        return min(offers, key=lambda v: v ^ cursor, default=0)
    check((thread, page) == (choose(ready), choose(free)), "wrong policy choice")
    if step in (1, 2):
        check(thread in tasks and page in pages, "reused policy offer")
        tasks[tasks.index(thread)] = 0
        pages[pages.index(page)] = 0
    return step, thread


def digest(data):
    return hashlib.sha256(data).hexdigest()


def members(fat, arches):
    check(struct.unpack_from("<IHBB", fat) == (0x1F0E70FA, 1, len(arches), 0), "FatELF header")
    members = {}
    end = 8 + 24 * len(arches)
    for i, arch in enumerate(arches):
        machine, abi, version, size, order, zero, offset, length = struct.unpack_from(
            "<HBBBBHQQ", fat, 8 + 24 * i)
        check((machine, abi, version, size, order, zero) == (PLATFORMS[arch][0], 0, 0, 2, 1, 0)
              and end <= offset and offset % 4096 == 0 and length > 64, "module slice")
        end = offset + length
        members[arch] = fat[offset:end]
    check(end == len(fat), "module trailer")
    return members


def inspect(target, *, version=VERSION, release=False):
    profile = "release" if release else "debug"
    image = target / "image/glenda-go-diagnostic" / profile / "universal"
    disk = image / "glenda.img"
    arches = media_arches(image)
    check(set(arches) == DIAGNOSTIC_ARCHES, "expected three diagnostic slices")
    slices = json.loads((image / "slices.json").read_bytes())
    raw = read(disk, "Glenda/boot.index")
    catalog = json.loads(raw)
    check("bindings" not in catalog and len(catalog["modules"]) == 1, "diagnostic catalog")
    module, = catalog["modules"]
    fat = read(disk, "Glenda/m0000002.fat")
    check(module == dict(id=2, name="go-receive", mode="kernel", file="m0000002.fat",
                         sha256=digest(fat)), "diagnostic identity")
    kernel_fat = read(disk, "Glenda/kernel.fatelf")
    check(catalog["kernel"] == "kernel.fatelf" and
          catalog["sha256"] == digest(kernel_fat), "kernel identity")
    kernels = members(kernel_fat, arches)
    for arch, member in members(fat, arches).items():
        source = target / "go-diagnostic" / arch
        code = (source / "module.elf").read_bytes()
        check(member == code, "module ELF differs from build")
        kernel = target / f"bin/glenda-{arch}-uefi-base/{profile}/{arch}/system/kernel.elf"
        check(kernel.read_bytes() == kernels[arch] and
              slices[arch]["kernel_sha256"] == digest(kernels[arch]), "base kernel changed")
        slices[arch].update(module_sha256=digest(code), metadata_sha256=digest(
            (source / "module.meta").read_bytes()))
        if version >= 10:
            checker = Path(__file__).resolve().parents[2] / "tools/llgo/check_rescue.py"
            subprocess.run([sys.executable, "-B", checker, source, arch, "linked"], check=True)
            for item in ("policy.ll", "rescue.ll"):
                slices[arch][item] = digest((source / item).read_bytes())
    evidence = dict(esp_sha256=digest(disk.read_bytes()), index_sha256=digest(raw),
                    module_sha256=digest(fat), slices=slices)
    if release:
        evidence["kernel_profile"] = profile
    return disk, evidence


def verify(serial, arch, index, *, version=VERSION, slices=None):
    lines = serial.decode(errors="replace").splitlines()
    check(not any(line.startswith(("GLENDA:FAIL", "GLENDA:FAULT", "GLENDA:EXCEPTION",
                                   "GLENDA:CARRIER_TIMEOUT", "GLENDA:CARRIER_INVARIANT",
                                   "GLENDA:CARRIER_CLOCK", "GLENDA:CARRIER_WINDOW",
                                   "GLENDA:RESIDENT", "GLENDA:CHAIN")) for line in lines), "diagnostic fault")
    check(sum(line.endswith(" cpus=1") for line in lines) == 1, "wrong CPU count")
    seen, metrics = [], []
    high_water = None
    dispatch_wall = policy_wall = 0
    tasks, pages = [16394, 16395], [2, 3]
    pending = None
    previous, clock, phase, charge = 1, None, None, None
    last = ticket = None
    wait_run = waiter = None
    for line in lines:
        if line.startswith(("GLENDA:PROGRESS_WAIT", "GLENDA:NOTIFY_WAIT")):
            check(version >= (15 if line.startswith("GLENDA:NOTIFY") else 13), "unexpected wait")
            clock, waiter, marker = progress(line, wait_run, clock, waiter)
            seen.append(marker)
            wait_run = None
        elif line.startswith("GLENDA:NOTIFY_EDGE"):
            match = NOTIFY_RE.fullmatch(line)
            check(version >= 15 and match and waiter, "unexpected wait result")
            principal, epoch, watched, oid, bits, seq, status, matched, observed = map(int, match.groups())
            check((principal, watched) == waiter[:2] and
                  oid == 0x40000000 + (principal-0x4000)*16 + 5,
                  "wrong notification registration")
            seen.append(f"GLENDA:NOTIFY_EDGE principal={principal} blocked={epoch} bits={bits} seq={seq}"
                        f" status={status} matched={matched} observed={observed}")
        elif line.startswith("GLENDA:WATCH_EDGE"):
            match = EDGE.fullmatch(line)
            check(version >= 14 and match and waiter, "unexpected notification record")
            principal, epoch, watched, oid, bits, seq = map(int, match.groups())
            check((principal, watched) == waiter[:2] and
                  oid == 0x40000000 + (principal-0x4000)*16 + 5,
                  "different ticket, notification or subject")
            seen.append(f"GLENDA:WATCH_EDGE principal={principal} blocked={epoch} bits={bits} seq={seq}")
        elif line.startswith(TICKETS[0]):
            match = FULL.fullmatch(line)
            check(version >= 12 and match and last is None, "invalid full ticket pool")
            last = int(match[1])
            check(256 <= last < 2**64-2, "invalid last ticket")
            seen.append(TICKETS[0])
        elif line.startswith(TICKETS[1]):
            match = PENDING.fullmatch(line)
            check(last is not None and match and ticket is None, "unmatched Unreserve")
            ticket, revoke = map(int, match.groups())
            check(ticket == last+1 and revoke == ticket+1, "mixed or lost ticket")
            seen.append(TICKETS[1])
        elif line.startswith(TICKETS[2]):
            match = FINISH.fullmatch(line)
            check(match and ticket == int(match[1]), "wrong Unreserve completion")
            seen.append(TICKETS[2])
        elif line.startswith("GLENDA:ENTRY_SLICE"):
            check(version >= 11 and charge is None, "unexpected reserve charge")
            previous, clock, phase, charge = reservation(line, previous, clock, phase)
            seen.append(f"GLENDA:ENTRY_SLICE seq={charge[0]}")
        elif line.startswith("GLENDA:NATIVE_SLICE"):
            match = SLICE.fullmatch(line)
            check(match is not None, "invalid native budget record")
            principal, seq, run, wall = map(int, match.groups()[1:])
            check(0 < run < 64_000_000 and run <= wall < 2_000_000_000, "native budget overrun")
            if principal in (16396, 16397, 16398, 16399):
                check(version >= 13 and run < 16_000_000 and wall < 250_000_000, "wait budget")
                if principal in (16396, 16398) and seq in (9, 13):
                    check(waiter and waiter[0] == principal and waiter[3] + wall <=
                          waiter[2]*1_000_000_000//clock, "resume exceeds original deadline")
                wait_run = (principal,seq,run,wall)
            if version >= 11 and principal == 16393:
                check(charge == (seq, run), "unmatched reserve settlement")
                charge = None
            if version >= 9 and principal in (16391, 16392):
                dispatch_wall += wall
                check(dispatch_wall < 2_000_000_000, "dispatch deadline")
            if slices is not None:
                slices.append(dict(principal=principal, seq=seq, run_ns=run, wall_ns=wall))
            marker = match.group(1)
            if version >= 10:
                if principal in (16393, 16394, 16395, 16387):
                    policy_wall += wall
                    check(policy_wall < 2_000_000_000, "policy wall deadline")
                if principal in (16394, 16395):
                    check(run < 16_000_000 and wall < 250_000_000 and seq == 5 and
                          principal == pending, "wrong collector activation")
                    marker = SCAN
                    pending = None
            seen.append(marker)
        elif version >= 10 and line.startswith("GLENDA:NATIVE_PICK"):
            check(pending is None, "missing collector")
            step, thread = decision(line, tasks, pages)
            if step in (1, 2):
                pending = thread
            seen.append(DECISION[step])
        elif line.startswith("GLENDA:GO_METRIC "):
            match = METRIC.fullmatch(line)
            check(match is not None, "invalid timing record")
            kind, *values = match.groups()
            total, median, p99, p999, maximum = map(int, values)
            check(0 < median <= p99 <= p999 <= maximum and
                  490*median + 9*p99 + p999 + maximum <= total <=
                  500*median + 490*p99 + 9*p999 + maximum and total < 2**64,
                  "impossible timing summary")
            metrics.append(dict(kind=kind, n=1000, ticks=total, p50=median, p99=p99,
                                p999=p999, max=maximum))
            if version >= 20:
                check(clock is not None and clock > 0, "missing machine clock")
                metrics[-1]["hz"] = clock
                if kind != "gc":
                    # Quantiles cover one full sample. A wave includes all
                    # sixteen tasks. Report only the aggregate completion rate.
                    count = 16000 if kind == "wave" else 1000
                    metrics[-1].update(completions=count, completions_per_second=count*clock//total)
            seen.append("GLENDA:GO_METRIC " + kind)
        elif line.startswith("GLENDA:GO_RETIRE"):
            match = RETIRE.fullmatch(line)
            check(match is not None, "invalid retirement")
            number, used, cleared = map(int, match.groups())
            check(0 < used <= 1 << 20 and used % 4096 == 0 and cleared == 3 * (1 << 20) + (128 << 10)
                  and high_water in (None, used), "changed retirement footprint")
            high_water = used
            seen.append(f"GLENDA:GO_RETIRE generation={number}")
        elif line.startswith("GLENDA:GO_ID"):
            check(line == f"GLENDA:GO_ID machine={PLATFORMS[arch][0]} index={index}",
                  "different machine or signed catalog")
            seen.append("GLENDA:GO_ID")
        elif line in LEGACY or line.startswith(("GLENDA:GO_", "GLENDA:WATCH_", "GLENDA:NOTIFY_", "GLENDA:PROGRESS_", "GLENDA:ENTRY_", "GLENDA:NATIVE_", "GLENDA:MODULE ", "GLENDA:UNLOAD ")):
            seen.append(line)
    check(tuple(seen) == EVENTS[version],
          "missing, duplicate or out-of-order runtime evidence")
    return metrics


def review(directory, evidence, *, version=VERSION):
    report = json.loads((directory / "diagnostic.json").read_bytes())
    expected = dict(evidence) if version == 1 else dict(evidence, schema=f"glenda-go-runtime-v{version}")
    check(set(report) == set(expected) | {"boots", "markers"} and
          all(report[k] == v for k, v in expected.items()), "different diagnostic image or version")
    check(tuple(report["markers"]) == EVENTS[version]
          and set(report["boots"]) == DIAGNOSTIC_ARCHES, "incomplete diagnostic matrix")
    for arch, result in report["boots"].items():
        serial = (directory / f"{arch}.log").read_bytes()
        check(result["serial_sha256"] == digest(serial) and result["cpus"] == 1
              and result["memory_mib"] == 2048, f"changed diagnostic evidence for {arch}")
        slices = []
        metrics = verify(serial, arch, evidence["index_sha256"], version=version, slices=slices)
        check(result.get("native_slices", []) == slices, "changed native measurements")
        check(result.get("metrics", []) == metrics, "changed runtime measurements")
    print("Verified three diagnostic transcripts against the build and ESP")


def boot(directory, arch, disk, expected):
    with tempfile.TemporaryDirectory(dir=directory) as tmp:
        cmd = firmware(arch, disk, Path(tmp), 1)
        while True:
            memory = Path("/proc/meminfo").read_text().split("MemAvailable:")[1].split()
            if memory[1] == "kB" and int(memory[0]) >= 5 * 1024 * 1024:
                break
            time.sleep(15)
        log = directory / f"{arch}.log"
        print("Booting", arch, flush=True)
        with log.open("xb") as stream:
            subprocess.run(cmd, stdin=subprocess.DEVNULL, stdout=stream,
                           stderr=subprocess.STDOUT, timeout=180, check=True)
        serial = log.read_bytes()
        check(digest(disk.read_bytes()) == expected, "changed ESP")
        return serial, dict(serial_sha256=digest(serial), cpus=1, memory_mib=2048,
                            machine=cmd[cmd.index("-machine")+1], cpu=cmd[cmd.index("-cpu")+1])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", type=Path, default=TARGET, help="isolated build target directory")
    parser.add_argument("--release", action="store_true", help="verify optimized base kernels")
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--output", type=Path, help="run and create a new evidence directory")
    action.add_argument("--review", type=Path, help="verify an existing evidence directory offline")
    versions = parser.add_mutually_exclusive_group()
    for version in range(1, VERSION):
        versions.add_argument(f"--legacy-v{version}", dest="version", action="store_const",
                              const=version, default=VERSION, help=f"review v{version} evidence only")
    args = parser.parse_args()
    if args.version != VERSION and not args.review:
        parser.error("legacy versions require --review")
    disk, evidence = inspect(args.target.resolve(), version=args.version, release=args.release)
    print("Inspected three diagnostic slices", evidence["esp_sha256"], flush=True)
    if args.review:
        review(args.review, evidence, version=args.version)
        return
    if not args.output:
        return
    args.output.mkdir(parents=True, exist_ok=False)
    results = {}
    for arch in ("aarch64", "riscv64", "x86_64"):
        serial, results[arch] = boot(args.output, arch, disk, evidence["esp_sha256"])
        results[arch]["native_slices"] = slices = []
        results[arch]["metrics"] = verify(serial, arch, evidence["index_sha256"], slices=slices)
        print(arch, "receive, suspend, resume, drain and unload verified", flush=True)
    report = dict(evidence, schema=SCHEMA, boots=results, markers=MARKERS)
    (args.output / "diagnostic.json").write_text(json.dumps(report, indent=2) + "\n")
    review(args.output, evidence)


if __name__ == "__main__":
    main()
