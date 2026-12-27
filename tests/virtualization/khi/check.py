#!/usr/bin/env python3
"""Boot the same approved KHI workload in isolated VM and hosted QEMU runs."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import struct
import subprocess
import tempfile

from linked_xnu import linked_xnu

MACH = "XNU Mach scheduler port"
FIXTURE = "KHI interoperability fixture"
VERSION = "xnu-12377.121.6 ac9718fb1af618d5ce8678d0dc6e8a58f252216f"
FROZEN = "xnu-12377.1.9 f6217f891ac0bb64f3d375211650a4c1ff8ca1ea"
VERSIONS = {v.split()[0]: v for v in (VERSION, FROZEN)}
MODES = (("xnu", "xnu-vm", "XnuVm"), ("hosted", "xnu-hosted", "XnuHosted"))


def source_profile(images, requested):
    expected = VERSIONS[requested] if requested else VERSION
    if (images / "mach.version").read_text().strip() != expected:
        raise ValueError("unexpected XNU source")
    return expected


def compare_control(previous, sample, common, frozen):
    if previous is None:
        return
    if frozen and previous["khb_sha256"] != sample["khb_sha256"]:
        raise RuntimeError("frozen XNU requires identical KHB1 bytes")
    if common and previous != sample:
        raise RuntimeError("KHB1 bytes or control results diverged across carriers")


def control_sample(output, hosted, exports, wrap):
    blocks = re.findall(rb"GLENDA:KHI KHB1 bytes=416 offered=(\d+) copy=([01]) sha256=([0-9a-f]{64})\r?$", output, re.M)
    control = re.findall(rb"GLENDA:KHI control accepted=(\d+) absolute=(\d+) avail=(\d+) used=(\d+)\r?$", output, re.M)
    if len(blocks) != 1 or len(control) != 1:
        raise RuntimeError("missing or duplicate KHI evidence")
    selected, seq, avail, used = map(int,control[0])
    if (int(blocks[0][0]) != (223 if exports else 31) or int(blocks[0][1]) != int(hosted)
            or selected not in ((223,) if exports else (15,31)) or seq < (65537 if wrap else 1)
            or not (avail == used == (seq & 65535))):
        raise RuntimeError("KHI feature negotiation or control cursor mismatch")
    return dict(khb_sha256=blocks[0][2].decode(), selected=selected, seq=seq, index=used)


def preflight_sample(data, common, workload):
    label = b"XNU Mach: " if workload == MACH else b"KHI fixture: "
    marker = label + b"KHB1 preflight truncated=416 invalid=11 unchanged=1"
    accept = label + b"KHB1 Accept console online"
    if (data.count(b"KHB1 preflight ") != int(common) or
            common and (data.splitlines().count(marker) != 1 or data.find(marker) >= data.find(accept))):
        raise RuntimeError("missing or inconsistent pre-Accept KHB1 checks")


def response_sample(output, common, control):
    rows = re.findall(rb"^KHI responses=([0-9a-f]{16}) fnv64=([0-9a-f]{16})\r?$", output, re.M)
    if len(rows) != int(common) or output.count(b"KHI responses=") != len(rows):
        raise RuntimeError("missing or duplicate KHI response checksum")
    if common:
        count, checksum = rows[0]
        if int(count, 16) != control["seq"]:
            raise RuntimeError("KHI response count disagrees with host")
        control["responses_fnv64"] = checksum.decode()


def hosted_stop(output, permits, irq):
    rows = re.findall(rb"^GLENDA:KHI hosted STW entries=(\d+) irq=(\d+) "
                      rb"reachable=2 reclaimed=1 released=2 stale=1 denied=1\r?$", output, re.M)
    if (len(rows) != 1 or output.count(b"GLENDA:KHI hosted STW ") != 1 or
            int(rows[0][1]) != irq or int(rows[0][0]) != permits - irq or permits <= irq):
        raise RuntimeError("unbalanced hosted activation or stale monitor access")
    return permits - irq


def idle_sample(output, enabled):
    matches = re.findall(rb"GLENDA:KHI idle outcome=([a-z]+) registered=([01]) slept=([01]) original=(\d+) settled=(\d+)\r?$",
                         output, re.M)
    proof = [reason for reason, _, _, _, _ in matches]
    previous = None
    for reason, registered, slept, original, settled in matches:
        if (registered, slept) != ((b"0", b"0") if reason == b"before" else (b"1", b"1")):
            raise RuntimeError("unexpected Idle registration boundary")
        if ((previous is not None and previous != int(original)) or
                int(settled) - int(original) != int(reason != b"deadline")):
            raise RuntimeError("lost local notification sequence")
        previous = int(settled)
    if (output.count(b"GLENDA:KHI idle outcome=") != len(proof) or
            output.count(b"XNU Mach: Idle stale IPI finite masked timer recall no self-wake") != int(enabled) or
            output.count(b"XNU Mach: Idle recall full=32 slow=64 untouched drained=32") != int(enabled) or
            output.count(b"XNU Mach: Idle omitted=8 retries=8 duplicate=8 empty=8 drained=256") != int(enabled) or
            proof != ([b"before", b"deadline", b"event", b"recall"] if enabled else [])):
        raise RuntimeError("incomplete or duplicate Idle registration / wake")
    return [s.decode() for s in proof]


def deferred_sample(data, enabled):
    expected = [
        b"XNU Mach: deferred sector completed reset retained sentinel",
        b"XNU Mach: detach pending busy cancel polls=2 forgotten restored=2 catalog=67",
        b"XNU Mach: block detached catalog=68 next=3 closed used=1 untouched=512",
        b"GLENDA:KHI deferred published=1 stale=2",
    ]
    records = [line for line in data.splitlines() if line.startswith((
        b"XNU Mach: deferred sector ", b"XNU Mach: detach pending ", b"XNU Mach: block detached ", b"GLENDA:KHI deferred "))]
    if records != (expected if enabled else []):
        raise RuntimeError("delayed block delivery mismatch")


def guard_sample(output, mach, irq):
    rows = re.findall(rb"^GLENDA:KHI guard bytes=256 irq=(\d+) warmup=(\d+)\r?$", output, re.M)
    if (len(rows) != int(mach and irq is not None) or output.count(b"GLENDA:KHI guard ") != len(rows) or
            rows and (not int(rows[0][0]) or sum(map(int, rows[0])) != irq)):
        raise RuntimeError("incomplete IRQ stack guard accounting")
    if rows:
        return dict(checked=int(rows[0][0]), warmup=int(rows[0][1]))


def resident_sample(output, mach, permits):
    depths = re.findall(rb"^XNU Mach: resident guard=256 tls=1 write_depth=(\d{5})\r?$", output, re.M)
    returns = re.findall(rb"^GLENDA:KHI resident returns=(\d+) tls=1 stack=1\r?$", output, re.M)
    if (len(depths) != int(mach) or output.count(b"XNU Mach: resident ") != len(depths) or
            depths and not 256 < int(depths[0]) <= 65536 - 256 or
            len(returns) != int(permits is not None) or output.count(b"GLENDA:KHI resident ") != len(returns) or
            returns and int(returns[0]) != permits):
        raise RuntimeError("invalid resident stack or TLS evidence")
    return {"write_depth": int(depths[0]) if depths else None, "checked_returns": permits}


def neon_sample(output, enabled, task):
    record = b"XNU Mach: NEON bytes=520 first=0 A=1 B=2 control=3 retired=0 slot=520 short=denied"
    rows = re.findall(rb"^GLENDA:KHI NEON sampled=(\d+)\r?$", output, re.M)
    if (output.count(b"XNU Mach: NEON ") != int(enabled) or
            output.splitlines().count(record) != int(enabled) or
            output.count(b"GLENDA:KHI NEON ") != len(rows) or
            len(rows) != int(enabled and task is not None) or
            rows and int(rows[0]) != task["interrupts"]):
        raise RuntimeError("incomplete NEON state or inconsistent IRQ observations")
    return int(rows[0]) if rows else 0


def task_sample(output, flat, enabled, hosted, khp=None):
    # Locate the unique arithmetic interval in the already digest-checked RX.
    signature = struct.pack("<6I", 0xd2884a0f, 0xf2a9690f, 0x91000e94,
                            0xf1000673, 0x54ffffc1, 0xaa1f03ef)
    if (flat.count(signature) != int(enabled) or
            output.count(b"XNU Mach: B noncooperative stack TLS task restored") != int(enabled) or
            output.count(b"GLENDA:KHI sample ") != int(enabled and hosted) or
            output.count(b"GLENDA:KHI EL1 sample ") != int(enabled and not hosted)):
        raise RuntimeError("unexpected task preemption evidence")
    if not enabled:
        return None
    if hosted:
        match = re.search(rb"GLENDA:KHI sample count=(\d+) pc_offset=(\d+) stack_depth=(\d+) invalid=0\r?$", output, re.M)
    else:
        match = re.search(rb"GLENDA:KHI EL1 sample count=(\d+) min_pc=(\d+) max_pc=(\d+) sp_offset=(\d+) invalid=0\r?$", output, re.M)
    if not match:
        raise RuntimeError("missing or invalid IRQ sample")
    if hosted:
        count, pc, depth = map(int, match.groups())
        last_pc = pc
    else:
        count, pc, last_pc, depth = map(int, match.groups())
        # The already verified KHP1 RW segment ends at __stack_top.
        if khp is None or len(khp) < 176:
            raise RuntimeError("hardware stack bounds missing")
        rw, _, initialized, memory = struct.unpack_from("<4Q", khp, 144)
        if memory < initialized + 65536:
            raise RuntimeError("hardware stack overlaps initialized data")
        depth = rw + memory - 0x40000000 - depth
    start = flat.index(signature) + 8
    interval = range(start, start + 16, 4)
    if not (count > 0 and pc <= last_pc and pc in interval and last_pc in interval
            and 32 <= depth <= 65520 and depth % 16 == 0):
        raise RuntimeError("IRQ outside B arithmetic loop or stack")
    if hosted:
        return dict(interrupts=count, pc_offset=pc, stack_depth=depth)
    return dict(interrupts=count, min_pc=pc, max_pc=last_pc, stack_depth=depth)


def verify(root, stem):
    meta = json.loads((root / f"{stem}.json").read_bytes())
    flat = (root / f"{stem}.bin").read_bytes()
    khp = (root / f"{stem}.khp").read_bytes()
    rx, = struct.unpack("<Q", (root / f"{stem}.rx").read_bytes())
    hosted = stem == "hosted"
    for name, blob in (("flat", flat), ("khp", khp)):
        if (len(blob) != meta[name + "_bytes"] or
                hashlib.sha256(blob).hexdigest() != meta[name + "_sha256"]):
            raise ValueError(f"{stem} {name} digest or length mismatch")
    expected = (b"KHP1", 1, 0, 183, 3 if hosted else 2, 12, len(khp), 0)
    if (meta["backend"] != ("hosted" if hosted else "hardware") or
            struct.unpack_from("<4sHHHHB3xQQ", khp) != expected or any(khp[13:16]) or
            khp[4096:] != flat or any(khp[176:4096]) or rx != meta["rx_bytes"]):
        raise ValueError("KHP1 identity or image mismatch")
    base = 0xfffffffec0000000 if hosted else 0x40000000
    if int(meta["entry"], 16) != base or not 0 < rx <= 2 << 20:
        raise ValueError("unapproved entry")
    segments = [struct.unpack_from("<4Q", khp, 80+32*i) for i in range(3)]
    last, end = base, 4096
    for addr, off, size, mem in segments:
        if (addr != last or off != 4096 + addr - base or (addr | off | mem) % 4096 or
                not 0 < size <= mem or off+size > len(khp) or any(khp[end:off])):
            raise ValueError("bad segment or nonzero gap")
        last, end = addr+mem, off+size
    if last-base > 0x1f800000 or segments[0][2:] != (rx, rx) or end != len(khp):
        raise ValueError("bad executable range")
    stack, tls, stride, bind, capacity, features = struct.unpack_from("<6Q", khp, 32)
    if hosted:
        if (features != 1<<10 or stack != 65536 or stride != 4096 or
                (stride | tls)%16 or tls < segments[2][2] or tls+stride > segments[2][3] or
                bind < segments[1][2] or (bind | capacity)%8 or capacity < 256 or
                bind+capacity+416 > segments[1][3]):
            raise ValueError("invalid hosted reservation")
    elif stack | tls | stride | bind | capacity or features != 1<<11:
        raise ValueError("invalid hardware profile")
    if meta["workload"] not in (MACH, FIXTURE):
        raise ValueError("unknown workload")
    return meta


def markers(output, mode, workload, wrap=False, slow=0):
    mach = workload == MACH
    label = b"XNU Mach: " if mach else b"KHI fixture: "
    expected = [b"GLENDA:SERVICE chimera", f"GLENDA:CHIMERA mode={mode} cpus=1".encode(),
                label + b"KHB1 Accept console online", label + b"full 32 Yield Idle console progress",
                label + b"full 32 unique completions drained", label + b"IPI masked retained acknowledged Idle"]
    rollover = label + b"avail used 65535 0 1 seq=65537"
    if wrap:
        expected.insert(-1, rollover)
    elif rollover in output:
        raise RuntimeError("unexpected queue rollover profile")
    if mode == "XnuHosted":
        if not re.search(rb"GLENDA:KHS1 roles=6 rx=\d+ ro=\d+ rw=\d+ stack=65536 TLS=0x[0-9a-f]+", output):
            raise RuntimeError("missing KHS1 role or carrier bounds")
    elif b"GLENDA:KHS1" in output:
        raise RuntimeError("unexpected hosted binding in a hardware VM")
    if mach:
        expected += [label + event for event in
                     (b"kernel_startup_bootstrap SCHED clock online",
                      b"kernel_bootstrap KHI profile VM IPC task_create_internal online",
                      b"kernel_thread_create init_thread retired fixed CTID ledger stack bound CPU bind clock verified",
                      b"thread_create_internal A B private ports checked",
                      b"rejected SP TLS x18 tagged-PC PSTATE x29 LR FAR ESR FP SIMD unknown-SVC",
                      b"task A blocked",
                      b"A task holds=2 thread stops=1 APC pending",
                      b"full 32 independent block reads=2 IRQ visible",
                      b"block read verified IRQ acknowledged",
                      b"task B wake A",
                      b"A resumed after nested holds mismatched resumes refused",
                      b"timer AST_PREEMPT B requeued", b"task A resumed exited",
                      b"ARM_THREAD_STATE64 x19-x28 bank cleared restored A=1 B=2 short=denied",
                      b"IPC dead names A B private refs=2 underflow denied stale cleared",
                      b"Mach activity traps=4 count=0,17 refused target=denied address=denied",
                      b"task zone live=1,2,3,2,1 ledgers=2 released=2",
                      b"task B resumed exited",
                      b"task_terminate_internal abort APC reaped A B", b"DualQ drained")]
    else:
        expected += [label + event for event in (b"task A", b"task B", b"two tasks Yield Leave")]
    if slow:
        if slow != 64:
            raise RuntimeError("unexpected slow record count")
        expected.insert(3, label + b"slow 64 NoResource Poll Cancel immutable")
        before = expected.index(label + (b"task B wake A" if mach else b"task A"))
        expected.insert(before, label + b"slow 64 Poll Forget stale checked reused=1")
    elif label + b"slow 64 " in output:
        raise RuntimeError("unaccounted slow record workload")
    if mode == "XnuHosted" and mach:
        el0 = re.search(rb"GLENDA:KHI EL0 mode=1 svc=4 resume=2,2,2,3 ext=520 decisions=(\d+) root=retired", output)
        if not el0 or int(el0[1]) < 4 or output.count(b"GLENDA:KHI EL0 mode=") != 1:
            raise RuntimeError("incomplete EL0 actions or unretired root")
        before = expected.index(label + b"task A blocked")
        expected[before:before] = [el0[0], label + b"EL0 mach_timebase_info_trap activity_id=1,3 resumed exited"]
    elif b"GLENDA:KHI EL0 " in output:
        raise RuntimeError("unexpected hosted user thread")
    if mode == "XnuHosted":
        stats = re.search(rb"GLENDA:KHI host permits=(\d+) irq=(\d+) inside=(\d+) charged_ticks=(\d+)", output)
        if not stats or output.count(b"GLENDA:KHI host permits=") != 1:
            raise RuntimeError("missing or duplicated hosted accounting")
        permits, irq, inside, ticks = map(int, stats.groups())
        if not permits > irq >= inside >= 0 or not ticks or (mach and not inside):
            raise RuntimeError("invalid host charge or missing XNU preemption")
        if wrap and permits < 2049:
            raise RuntimeError("too few carrier admissions for ring rollover")
        hosted_stop(output, permits, irq)
        expected.append(stats[0])
        expected.append(b"GLENDA:KHI hosted STW entries=")
        expected.append(b"GLENDA:KHI Leave kind=2 status=0")
    if mode == "XnuVm":
        go = re.search(rb"GLENDA:VM1 Go handoffs=(\d+) resumes=(\d+) suspended_scan=1(?:\r?\n|$)", output)
        if (not go or output.count(b"GLENDA:VM1 Go handoffs=") != 1 or
                int(go[1]) < (2049 if wrap else 1) or int(go[1]) != int(go[2])):
            raise RuntimeError("unbalanced Go VM handoff or missing suspended root scan")
        expected.append(go[0])
    elif b"GLENDA:VM1 Go handoffs=" in output:
        raise RuntimeError("hardware handoff in hosted mode")
    expected += [b"GLENDA:CHIMERA retired monitor_calls=", f"GLENDA:STOPPED {mode}".encode()]
    forbidden = [b"GLENDA:FAIL", b"Kernel panic", b"VM1 Linux /init", b"linux-persona",
                 b"KHI fixture: " if mach else b"XNU Mach: "]
    if any(marker in output for marker in forbidden):
        raise RuntimeError("mixed workload or failed boot")
    if (b"retaining EL2" in output) != (mode == "XnuVm"):
        raise RuntimeError("wrong execution backend")
    pos = 0
    for marker in expected:
        if output.count(marker) != 1 or (pos := output.find(marker, pos)) < 0:
            raise RuntimeError(f"missing, duplicate or out-of-order {marker!r}")
        pos += len(marker)
    retired = re.search(rb"retired monitor_calls=(\d+)(?:\r?\n|$)", output)
    if not retired or int(retired[1]) < (2049 if wrap else 20):
        raise RuntimeError("incomplete monitor trace")
    return int(retired[1])


def evidence(output, mode, dev_slice):
    fat = re.findall(rb"(\d+) ISA\(s\), kernel FatELF SHA-256 ([0-9a-f]{64})(?:\r?\n|$)", output)
    if len(fat) != 1 or int(fat[0][0]) != (1 if dev_slice else 4):
        raise RuntimeError("missing or unexpected kernel image composition")
    result = {"isa_count": int(fat[0][0]), "kernel_sha256": fat[0][1].decode()}
    if mode == "XnuVm":
        values = re.search(rb"GLENDA:VM1 Go handoffs=(\d+) resumes=(\d+) suspended_scan=(\d+)", output)
        keys = ("handoffs", "resumes", "suspended_scan")
    else:
        values = re.search(rb"GLENDA:KHI host permits=(\d+) irq=(\d+) inside=(\d+) charged_ticks=(\d+)", output)
        keys = ("permits", "irq", "inside", "charged_ticks")
    if not values:
        raise RuntimeError("missing execution accounting")
    result.update(zip(keys, map(int, values.groups())))
    if mode == "XnuHosted":
        result["stw_entries"] = hosted_stop(output, result["permits"], result["irq"])
    elif b"GLENDA:KHI hosted STW " in output:
        raise RuntimeError("hosted activation on hardware")
    return result


def management(output, mode, placement, slices, image_digest):
    backend = 2 if mode == "XnuVm" else 3
    mgr = 1 if placement == "user" else 2
    el = 0 if mgr == 1 else (2 if backend == 2 else 1)
    line = (f"GLENDA:MANAGER mode={mgr} el={el} admin=0 denied=2 backend={backend} "
            f"machine=183 cpus=1 devices=7 slices={slices} manager=").encode()
    approval = re.search(line + rb"([0-9a-f]{64}) image=([0-9a-f]{64})(?:\r?\n|$)", output)
    if (not approval or output.count(b"GLENDA:MANAGER ") != 3 or
            approval[2].decode() != image_digest):
        raise RuntimeError("unverified management privilege, scope or image")
    registration, grants = ("0520", 6) if mgr == 1 else ("040A", 5)
    retired = (f"GLENDA:MODULE mode={mgr} registration={registration} grants={grants} "
               "lifecycle=1,2,3,4,5 retired=1").encode()
    if output.count(b"GLENDA:MODULE ") != 1:
        raise RuntimeError("invalid management module count")
    markers = (b"Glenda UEFI: GMI1 Chimera approved",
               b"GLENDA:APPROVED GMI1 Chimera modules=4 instances=4 bindings=2",
               b"GLENDA:RESIDENT execution=online memory=online allocation=ok stale=denied",
               b"GLENDA:VIEW partition=1 version=1 resources=7 stale=denied transport=0510",
               approval[0], b"GLENDA:CHIMERA mode=", b"GLENDA:MANAGER running state_seq=3",
               b"KHB1 Accept console online", b"GLENDA:VIEW closed=1 retired=1",
               retired, b"GLENDA:MANAGER stopped state_seq=5 calls=9 mappings=0",
               b"GLENDA:CHIMERA retired")
    offset = 0
    for marker in markers:
        pos = output.find(marker, offset)
        if pos < 0 or output.count(marker) != 1:
            raise RuntimeError(f"missing or late management event {marker!r}")
        offset = pos + len(marker)
    return {"index": "GMI1", "view_transport": "0510", "registration": registration, "grants": grants, "placement": placement, "manager_el": el, "manager_sha256": approval[1].decode()}


def export_clients(output, tools, enabled):
    """Match every Native export client to a distinct signed image launch."""
    if output.count(b"GLENDA:EXPORT ") != (3 if enabled else 0):
        raise RuntimeError("unexpected export client count")
    if not enabled:
        return []
    if len(tools) != 3:
        raise RuntimeError("missing tool image")
    pattern = (rb"GLENDA:EXPORT el=0 slot=([456]) principal=([1-9]\d*) "
               rb"b2=(\d+) paired=(\d+) replay=(\d+) denied=(\d+) "
               rb"retired=1 image=([0-9a-f]{64})\r?$")
    matches = list(re.finditer(pattern, output, re.M))
    owners = {tool["principal"] for tool in tools}
    owners.update(int(m[2]) for m in matches)
    if (len(matches) != 3 or len(owners) != 6 or
            not 0 <= output.find(b"GLENDA:MANAGER running state_seq=3") < matches[0].start()
            or matches[-1].end() >= output.find(b"KHI tunnel echoed KHR1")):
        raise RuntimeError("missing independent export launches")
    expected = [(4, 10, 1, 1, 2), (5, 7, 3, 1, 1), (6, 3, 2, 0, 1)]
    results = []
    for m, want in zip(matches, expected):
        facts = (int(m[1]), *map(int, m.groups()[2:6]))
        if facts != want or m[7].decode() != tools[0]["sha256"]:
            raise RuntimeError("export client receipts")
        results.append(dict(slot=facts[0], principal=int(m[2]), b2=facts[1],
                            paired=facts[2], replay=facts[3], denied=facts[4]))
    return results


def disconnect_proof(output, owners, enabled):
    marks = [b"GLENDA:EXPORT_CUT ",b"GLENDA:EXPORT_DRAIN ",b"KHR1 replies 2 3 1 revoked file closed"]
    if any(output.count(mark) != int(enabled) for mark in marks):
        raise RuntimeError("missing or unexpected disconnect probe")
    if not enabled:
        return None
    cut = re.search(rb"GLENDA:EXPORT_CUT el=0 principal=([1-9]\d*) pending=2 posted=2 revoked=1 send_drained=2 roots_retired=1\r?$",output,re.M)
    close = re.search(rb"GLENDA:EXPORT_DRAIN principal=([1-9]\d*) disposition=closed published=0 retry=0 serial=3\r?$",output,re.M)
    if not cut or not close or cut[1]!=close[1] or len(owners)!=6 or int(cut[1]) in {v["principal"] for v in owners}:
        raise RuntimeError("invalid disconnect identity or cleanup")
    if not (0<=output.find(b"GLENDA:EXPORT el=0 slot=4 ")<cut.start()<close.start()<output.find(marks[2])<
            output.find(b"GLENDA:EXPORT el=0 slot=5 ")):
        raise RuntimeError("incorrect completion order")
    return dict(principal=int(cut[1]), outstanding=2, order=[2,3,1], late_grant="closed", retries=0)


def clients(output, image):
    """Bind three independent Native clients to one signed image."""
    if output.count(b"GLENDA:TOOL ") != (3 if image else 0):
        raise RuntimeError("unexpected management tool count")
    if not image:
        return []
    digest = hashlib.sha256(image).hexdigest()
    pattern = (rb"GLENDA:TOOL el=0 role=(launch|audit|terminal) principal=([1-9]\d*) "
               rb"b2=(\d+) d87=(\d+) replay=(\d+) denied=(\d+) console=(\d+) "
               rb"imports=(\d+) crossed=(\d+) retired=1 image=([0-9a-f]{64})\r?$")
    matches = list(re.finditer(pattern, output, re.M))
    if (len(matches) != 3 or len({m[2] for m in matches}) != 3 or
            not matches[0].end() < output.find(b"GLENDA:MANAGER running state_seq=3") < matches[1].start()):
        raise RuntimeError("missing distinct clients or actual execution")
    results = []
    expected = [(b"launch", 16, 1, 3, 0, 0, 0),
                (b"audit", 9, 1, 2, 2, 2, 7),
                (b"terminal", 5, 1, 0, 1, 0, 0)]
    for m, want in zip(matches, expected):
        facts = (m[1], *map(int, m.groups()[2:6]), int(m[8]), int(m[9]))
        n = int(m[7])
        if (facts != want or m[10].decode() != digest or
                not (0 < n <= 4096 if m[1] == b"terminal" else n == 0)):
            raise RuntimeError("invalid client receipt or console bounds")
        results.append(dict(role=m[1].decode(), principal=int(m[2]), b2=facts[1],
                            grants=facts[2], replay=facts[3], denied=facts[4],
                            console_bytes=n, imports=facts[5], crossed=facts[6], sha256=digest))
    return results


def run(command, path, timeout):
    with path.open("wb") as log:
        proc = subprocess.Popen(command, stdout=log, stderr=subprocess.STDOUT,
                                stdin=subprocess.DEVNULL, start_new_session=True)
        try:
            if proc.wait(timeout=timeout) != 0:
                raise RuntimeError(f"boot failed, see {path}")
        finally:
            if proc.poll() is None:
                os.killpg(proc.pid, signal.SIGTERM)
                try:
                    proc.wait(timeout=3)
                except subprocess.TimeoutExpired:
                    os.killpg(proc.pid, signal.SIGKILL)
                    proc.wait()
    return path.read_bytes()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("images", type=Path)
    parser.add_argument("--glenda", type=Path)
    parser.add_argument("--xnu-version", choices=VERSIONS, help="required Apple source for Mach (default xnu-12377.121.6)")
    parser.add_argument("--dev-slice", action="store_true")
    parser.add_argument("--release", action="store_true")
    parser.add_argument("--links", action="store_true", help="use 0328 for SPI 64 in the hardware backend only")
    parser.add_argument("--resource-probe", action="store_true")
    parser.add_argument("--icount", action="store_true",
                        help="functional tests only, use the fixed instruction clock and single-threaded TCG")
    parser.add_argument("--move-probe", action="store_true")
    parser.add_argument("--access-probe", action="store_true")
    parser.add_argument("--channels", action="store_true")
    parser.add_argument("--native-exports", action="store_true")
    parser.add_argument("--late-block", action="store_true")
    parser.add_argument("--disorder", action="store_true")
    parser.add_argument("--tool", action="store_true")
    parser.add_argument("--placement", choices=("kernel", "user", "both"), default="kernel")
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--report", type=Path, required=True)
    parser.add_argument("--timeout", type=int, default=180)
    parser.add_argument("--rounds", type=int, default=1)
    args = parser.parse_args()
    if min(args.rounds, args.timeout) <= 0:
        parser.error("rounds and timeout must be positive")
    args.report.mkdir(parents=True, exist_ok=True)
    cmd = [str(args.glenda.resolve())] if args.glenda else ["cargo", "xtask"]
    cmd += ["--config", "aarch64-uefi-base"]
    if args.offline:
        cmd.append("--offline")
    cmd.append("run")
    if args.release:
        cmd.append("--release")
    if args.dev_slice:
        cmd.append("--dev-slice")
    if args.icount and args.move_probe:
        parser.error("CPU handoff testing requires the ordinary parallel TCG configuration")
    if args.icount:
        os.environ["GLENDA_VM_ICOUNT"] = "1"
    else:
        os.environ.pop("GLENDA_VM_ICOUNT", None)
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        images = {}
        for stem, _, _ in MODES:
            for suffix in ("bin", "rx", "khp", "json"):
                name = f"{stem}.{suffix}"
                (root/name).write_bytes((args.images/name).read_bytes())
            images[stem] = verify(root, stem)
        workload = images["xnu"]["workload"]
        slow = images["xnu"].get("slow_records", 0)
        if type(slow) is not int or slow not in (0, 64) or images["hosted"].get("slow_records", 0) != slow:
            raise ValueError("inconsistent slow record workload")
        common = images["xnu"].get("common_rx",False)
        if any(i.get("common_rx",False) is not common or (common and i["rx_bytes"]!=131072) for i in images.values()):
            raise ValueError("invalid common RX profile")
        simd = images["xnu"].get("simd", False)
        if (type(simd) is not bool or images["hosted"].get("simd", False) is not simd or
                simd and workload != MACH):
            raise ValueError("inconsistent NEON task profile")
        common_proof=None
        wrap = images["xnu"].get("ring_wrap", False)
        if type(wrap) is not bool or images["hosted"].get("ring_wrap", False) is not wrap:
            raise ValueError("backends use different queue rollover profiles")
        if images["hosted"]["workload"] != workload:
            raise ValueError("backends use different workloads")
        report = {"accelerator": "TCG", "release": args.release, "icount_functional_only": args.icount, "workload": workload, "images": images, "boots": []}
        if workload == MACH:
            version = source_profile(args.images, args.xnu_version)
            report["source"] = version
            for stem, meta in images.items():
                if meta.get("linked_hook_objects") != 2:
                    raise ValueError("wrong Mach port object set")
                meta["linked_xnu"] = linked_xnu(
                    (args.images / f"{stem}.elf").read_bytes(),
                    (root / f"{stem}.bin").read_bytes(), int(meta["entry"], 16), meta["rx_bytes"],
                    legacy=version == FROZEN)
        elif args.xnu_version:
            parser.error("--xnu-version requires a Mach workload")
        if args.move_probe and workload != MACH:
            parser.error("--move-probe requires Mach")
        policy = root/"etc/glenda/chimera.mode"
        policy.parent.mkdir(parents=True)
        if any(image.get("exports", False) is not args.channels for image in images.values()):
            parser.error("build both carriers with KHI_CHANNELS=1 exactly when --channels is selected")
        if (args.disorder and not args.native_exports or
                any(i.get("disorder", False) is not args.disorder for i in images.values())):
            parser.error("--disorder requires --native-exports and matching KHI_DISORDER=1 payloads")
        if args.native_exports and not (args.channels and args.tool):
            parser.error("--native-exports requires --channels --tool")
        if any(i.get("late", False) is not args.late_block for i in images.values()):
            parser.error("--late-block requires matching KHI_LATE=1 payloads")
        if args.late_block:
            (policy.parent/"chimera.block").write_text("defer-read-v1\n")
        if args.channels:
            (policy.parent/"chimera.channels").write_text("clients-v2\n" if args.disorder else "clients-v1\n" if args.native_exports else "probe-v1\n")
        if args.tool:
            subprocess.run([str(Path(__file__).resolve().parent.parent/"tool/build.sh"),str(root/"guest.elf")],check=True)
            (policy.parent/"chimera.client").write_text("tool-v2\n")
        if args.access_probe:
            (policy.parent/"chimera.access").write_text("scopes-v1\n")
        if args.resource_probe:
            (policy.parent/"chimera.probe").write_text("resources-v1\n")
        for placement in (("kernel", "user") if args.placement == "both" else (args.placement,)):
            prefix = placement + "-" if args.placement == "both" else ""
            policy.write_text(placement + "\n")
            for i in range(args.rounds):
                for stem, boot, mode in MODES:
                    links = args.links and boot == "xnu-vm"
                    link_policy = policy.parent/"chimera.links"
                    if links:
                        link_policy.write_bytes(b"khi-v1")
                    else:
                        link_policy.unlink(missing_ok=True)
                    move = args.move_probe and boot == "xnu-hosted"
                    selection = policy.parent/"chimera.move"
                    if move:
                        selection.write_text("external-v1\n")
                    else:
                        selection.unlink(missing_ok=True)
                    path = args.report/f"{prefix}{boot}-{i}.log"
                    data = run(cmd+["-v", "--rootfs", str(root), "--boot", boot], path, args.timeout)
                    failure = re.search(rb"GLENDA:FAIL[^\r\n]*", data)
                    if failure:
                        raise RuntimeError(f"{path}: {failure[0].decode('utf-8', 'replace')}")
                    if data.count(b"VM functional clock=icount shift=1 tcg=single") != int(args.icount):
                        raise RuntimeError("incorrect functional timing configuration")
                    remap = b"XNU Mach: A wait stack withdrawn B private A restored TLS checked old leaf cleared"
                    if data.count(remap) != int(images[stem].get("remap", False)):
                        raise RuntimeError("missing or unexpected suspended stack remap")
                    reset = b"XNU Mach: block reset gen=2 stale=2 untouched=512 used=1 duplicate=empty IRQ acknowledged"
                    if data.count(reset) != int(images[stem].get("rebind", False)):
                        raise RuntimeError("missing or unexpected block rebind")
                    producers = b"KHI producers staged=B release=AB used=BA notify=1 duplicate=empty"
                    if data.count(producers) != int(images[stem].get("producers", False)):
                        raise RuntimeError("control producer proof mismatch")
                    calls = markers(data, mode, workload, wrap, slow)
                    proof = evidence(data, mode, args.dev_slice)
                    deferred_sample(data, args.late_block)
                    preflight_sample(data, common, workload)
                    sample=control_sample(data, stem=="hosted", args.channels, wrap)
                    response_sample(data, common, sample)
                    compare_control(common_proof, sample, common, report.get("source") == FROZEN)
                    common_proof=sample
                    proof["control"]=sample
                    proof["late_block"] = args.late_block
                    proof["idle"] = idle_sample(data, images[stem].get("idle_test", False))
                    proof["task_sample"] = task_sample(
                        data, (root / f"{stem}.bin").read_bytes()[:images[stem]["rx_bytes"]],
                        images[stem].get("preempt", False), stem == "hosted", (root / f"{stem}.khp").read_bytes())
                    proof["irq_guard"] = guard_sample(data, workload == MACH, proof.get("irq"))
                    proof["resident"] = resident_sample(data, workload == MACH, proof.get("permits"))
                    proof["neon_samples"] = neon_sample(data, simd, proof["task_sample"])
                    channel = b"GLENDA:KHR1 transport frames=5 tunnel=1 blocked=1 file=19 agent=20 closed=2"
                    if args.native_exports:
                        channel = b"GLENDA:KHR1 clients=3 frames=5 tunnel=1 closed=2"
                    if args.disorder:
                        channel = b"GLENDA:KHR1 clients=4 frames=7 tunnel=1 closed=3"
                    guest_done = b"KHI tunnel echoed KHR1 file closed program 1 exited"
                    if (data.count(channel)!=int(args.channels) or data.count(guest_done)!=int(args.channels)
                            or args.channels and data.index(guest_done)>data.index(channel)):
                        raise RuntimeError("incomplete channel transport")
                    proof["channels"] = args.channels
                    proof["clients"] = clients(data, (root/"guest.elf").read_bytes() if args.tool else None)
                    proof["exports"] = export_clients(data, proof["clients"], args.native_exports)
                    proof["disorder"] = disconnect_proof(data,proof["clients"]+proof["exports"],args.disorder)
                    probe = b"GLENDA:RESOURCE virtual_volume=1 owners=2 versions=4 conflict=3 blocked=2 late=2 view=alive"
                    if data.count(probe)!=int(args.resource_probe):
                        raise RuntimeError("unexpected resource probe count")
                    if len(re.findall(rb"GLENDA:KHI external stop=0523 move=0524 source=0 target=1 denied=2 AP=[1-9]\d* quiescent=1", data)) != int(move):
                        raise RuntimeError("unexpected user handoff count")
                    if data.count(b"GLENDA:KHI work kick=4 again=3 status=3 stale=4 action=2,2,2,3") != int(workload==MACH and boot=="xnu-hosted"):
                        raise RuntimeError("unexpected fault race count")
                    if data.count(b"GLENDA:KHI EL0 A=taken B=exit roots=2 cross_fault=denied") != int(move):
                        raise RuntimeError("unexpected secondary thread evidence")
                    policy_calls = re.findall(rb"GLENDA:EXECUTION transport=0510 calls=(\d+) closed=1",data)
                    want_calls=0
                    if workload==MACH and boot=="xnu-hosted":
                        decisions=int(re.search(rb"ext=520 decisions=(\d+)",data)[1])
                        want_calls=24+2*decisions+4*int(move)
                    if policy_calls != [str(want_calls).encode()]:
                        raise RuntimeError("execution request count disagrees with physical decisions")
                    stw=b"GLENDA:VM1 STW roots=1 reachable=2 reclaimed=1 completed_during_stw=1 released=2 stale=1"
                    if data.count(stw)!=int(boot=="xnu-vm"):
                        raise RuntimeError("suspended root or late callback evidence missing")
                    if data.count(b"GLENDA:LINKS ")!=int(links):
                        raise RuntimeError("unexpected notification profile")
                    if links:
                        m=re.search(rb"GLENDA:LINKS root=([1-9]\d*) traps=([1-9]\d*) exits=([1-9]\d*) bells=0 wakes=0 lines=([1-9]\d*) retired=1 stale=1\r?\n",data)
                        if not m or m[2]!=m[3] or int(m[4])%2:
                            raise RuntimeError("unbalanced KHI line or unexpected MMIO acceleration")
                        proof["irq_link"]={"root":int(m[1]),"exits":int(m[3]),"changes":int(m[4])}
                    proof["suspended_sweep"]=boot=="xnu-vm"
                    proof["execution_calls"]=want_calls
                    proof["moved"]=move
                    proof["resource_probe"] = args.resource_probe
                    scopes = b"GLENDA:SCOPES branches=5 grants=4 denied=9 stale=2 closed=3"
                    if data.count(scopes)!=int(args.access_probe):
                        raise RuntimeError("unexpected scope probe count")
                    proof["access_probe"] = args.access_probe
                    proof.update(management(data, mode, placement, proof["isa_count"], images[stem]["khp_sha256"]))
                    if any((proof["manager_sha256"] == prior["manager_sha256"]) !=
                           (placement == prior["placement"]) for prior in report["boots"]):
                        raise RuntimeError("management image inconsistent with placement")
                    report["boots"].append({"boot": boot, "monitor_calls": calls,
                                            **proof,
                                            "log": path.name, "sha256": hashlib.sha256(data).hexdigest()})
                    print(f"{workload} {placement} {boot} {i+1}/{args.rounds} calls={calls}", flush=True)
                    (args.report/"khi.json").write_text(json.dumps(report, indent=2)+"\n")



if __name__ == "__main__":
    main()
