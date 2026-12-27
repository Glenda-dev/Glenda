"""Replay the three authenticated-root guests' serial receipts for Linux handoff."""

import argparse
import hashlib
import json
from pathlib import Path
import re
from types import SimpleNamespace


def syscalls(arch):
    """Decode raw Linux syscall traces using the deployed ISA, never the host."""
    machines = {"x86_64": 62, "aarch64": 183, "riscv64": 243, "loongarch64": 258}
    if arch not in machines:
        raise ValueError("unsupported Linux ABI")
    amd64 = arch == "x86_64"
    return SimpleNamespace(
        machine=machines[arch],
        read=0 if amd64 else 63,
        write=1 if amd64 else 64,
        close=3 if amd64 else 57,
        seek=8 if amd64 else 62,
        mmap=9 if amd64 else 222,
        pread=17 if amd64 else 67,
        writev=20 if amd64 else 66,
        dup=32 if amd64 else 23,
        replace_fd=33 if amd64 else 24,
        sendfile=40 if amd64 else 71,
        connect=42 if amd64 else 203,
        bind=49 if amd64 else 200,
        listen=50 if amd64 else 201,
        clone=56 if amd64 else 220,
        sync=74 if amd64 else 82,
        futex=202 if amd64 else 98,
        openat=257 if amd64 else 56,
        renameat=264 if amd64 else 38,
        accept4=288 if amd64 else 242,
        eventfd=290 if amd64 else 19,
        epoll=(232, 281) if amd64 else (22,),
        opens=(2, 257) if amd64 else (56,),
        # Alternate open, dup, fcntl and close_range syscalls.
        aliases=(2, 33, 72, 85, 292, 436, 437) if amd64 else (24, 25, 436, 437),
        # read, close, readv, preadv and preadv2.
        cold_access="0|3|19|295|327" if amd64 else "63|57|65|69|286",
    )


def ordered(data, *patterns):
    position = 0
    for pattern in patterns:
        if data.count(pattern) != 1 or (position := data.find(pattern, position)) < 0:
            raise ValueError(f"missing, duplicated or reordered {pattern!r}")
        position += len(pattern)


def verify_http(
    log, sendfile, abi, remote=False, blocked=False, cold=False, wire=False, direct=False
):
    """Match Nginx's own worker and aio thread against all three range responses."""
    [(master, worker)] = re.findall(rb"(\d+)#\d+: start worker process (\d+)", log)
    ordered(
        log,
        b'using the "epoll" event method',
        b"nginx/1.30.9",
        b"start worker process " + worker,
        b"KEEP HTTP first 206",
        b"KEEP B open",
        b"HANDOFF B A-disconnected",
        b"KEEP HTTP reused 206",
        b"KEEP B flushed",
        b"KEEP HTTP fresh 206",
        master + b"#" + master + b": worker process " + worker + b" exited with code 0",
        b"KEEP HTTP graceful",
    )
    trace = re.findall(
        rb"GLENDA:TRACE t=(\d+) a=(\d+) b=0x([a-f0-9]+) c=0x([a-f0-9]+) d=0x([a-f0-9]+)",
        log,
    )

    def calls(tid, *numbers):
        return [
            (int(b, 16), int(c, 16), int(d, 16))
            for t, a, b, c, d in trace
            if int(t) == tid and int(a) in numbers
        ]

    first, after = log.split(b"HANDOFF B A-disconnected")
    waits = [(0x3000000, 0x3000004, 0, 2)]
    details = {}
    if not remote:
        [returned] = map(int, re.findall(rb"KEEP CPU returned tid=(\d+)", log))
        read = rb"TRACE t=%d a=%d b=0x([a-f0-9]+) c=0x([a-f0-9]+) d=0x8\r?\n" % (returned, abi.read)
        [(file_fd, buf)] = re.findall(read, first)
        if re.findall(read, after) != [(file_fd, buf)] or len(calls(returned, abi.read)) != 2:
            raise ValueError("returned thread lost the original descriptor or read buffer")
        waits.append((0x200000C, 0x2000010, 128, returned))
        details["returned_fd"] = int(file_fd, 16)
    for source, target, flags, waiter in waits:
        moved = f"TRACE t=1 a={abi.futex} b={source:#x} c={flags | 4:#x} d=0x1".encode()
        wake = f"TRACE t=1 a={abi.futex} b={target:#x} c={flags | 1:#x} d=".encode()
        waited = f"TRACE t={waiter} a={abi.futex} b={source:#x} c={flags:#x} d=0x0".encode()
        ordered(first, moved, b"KEEP B open")
        ordered(after, wake + b"0x1", wake + b"0x0", b"KEEP wake ")
        ordered(after, waited, b"KEEP wake ")
    worker = int(worker)
    [(flags, _, thread)] = calls(worker, abi.clone)
    if not flags & 0x10000 or thread == worker or not calls(worker, *abi.epoll):
        raise ValueError("missing Nginx thread or epoll")
    sockets = [fd for _, _, fd in calls(worker, abi.accept4) if fd < 1 << 31]
    if direct and len(sockets) == 2:
        [(listener, _, status)] = calls(int(master), abi.bind)
        if (
            status
            or calls(1, abi.connect)
            or any(fd != listener for fd, _, _ in calls(worker, abi.accept4))
        ):
            raise ValueError("wrong listener or PID 1 loopback")
        if not calls(int(master), abi.listen) or any(
            fd != listener or rc for fd, _, rc in calls(int(master), abi.listen)
        ):
            raise ValueError("missing listen")
        _, old_stream, new_stream = log.split(b"PROXY offer")
        for i, (stream, fd) in enumerate(zip((old_stream, new_stream), sockets)):
            _, lifetime = stream.split(
                f"TRACE t={worker} a={abi.accept4} b={listener:#x} ".encode()
            )
            if not re.match(rb"c=0x[0-9a-f]+ d=0x%x\r?\n" % fd, lifetime):
                raise ValueError("mismatched accepted fd")
            markers = [b"WIRE message step=0", b"HANDOFF B A-disconnected"] if not i else []
            ordered(
                lifetime,
                *markers,
                f"TRACE t={worker} a={abi.close} b={fd:#x} c=0x0 d=0x0".encode(),
                b"PROXY state=70",
            )
        details["listener_fd"] = listener
    if (not direct and len(set(sockets)) != 2) or len(sockets) != 2:
        raise ValueError("expected exactly two accepts by the same worker")
    expected = [sockets[0], sockets[0], sockets[1]]
    reads = calls(thread, abi.sendfile if sendfile else abi.pread)
    if [n for _, _, n in reads] != [8, 8, 8] or calls(
        thread, abi.pread if sendfile else abi.sendfile
    ):
        raise ValueError("wrong aio path or byte count")
    files = [c if sendfile else b for b, c, _ in reads]
    opened = [fd for _, _, fd in calls(worker, *abi.opens)]
    if opened[-3:] != files:
        raise ValueError("aio file descriptor mismatch")
    writes = reads if sendfile else calls(worker, abi.writev)
    if [fd for fd, _, _ in writes] != expected:
        raise ValueError("original and fresh Nginx TCP sockets")
    events = {fd for _, _, fd in calls(worker, abi.eventfd)}
    if [n for fd, _, n in calls(thread, abi.write) if fd in events] != [8, 8, 8]:
        raise ValueError("aio eventfd notifications")
    if remote:
        parked = f"TRACE t={thread} a=1013 b={abi.futex:#x} ".encode()
        before, returned = first.split(b"KEEP aio returned")
        if blocked:
            [seq] = re.findall(rb" tid=%d seq=(\d+) dispatch=blocked pc=" % thread, returned)
            [pc] = re.findall(rb" dispatch=blocked pc=(0x[a-f0-9]+)", returned)
            if int(pc, 16) == 0:
                raise ValueError("missing retry pc")
            details["restart_pc"] = pc.decode()
        else:
            ordered(returned, parked, b"KEEP B open")
        [addr] = set(b for b, c, d in calls(thread, abi.futex) if c == 128 and d == 0)
        wake = f"TRACE t={worker} a={abi.futex} b={addr:#x} c=0x81 d=0x1".encode()
        resumed = f"TRACE t={thread} a={abi.futex} b={addr:#x} c=0x80 d=0x0".encode()
        ordered(after.split(b"KEEP HTTP reused 206")[0], wake, resumed)
        details["private_futex"] = hex(addr)
        if blocked:
            _, pending = before.split(f"TRACE t={thread} a={abi.write} ".encode())
            seal = f"KEEP B sealed blocked tid={thread} seq={int(seq)} pc={pc.decode()} key={addr:#x}".encode()
            ordered(pending, parked, seal)
            if resumed in returned or parked in returned:
                raise ValueError("early resumption")
        seeks = calls(1, abi.seek)
        old_fd = seeks[0][0] if seeks else -1
        expected_seeks = [
            (old_fd, n, pos) for n, pos in [(0, 8), (0, 8), (0, 16), (0, 24), (16, 16)]
        ]
        expected_reads = [8, 8, 8]
        if wire:
            [(source, _, alias)] = calls(1, abi.dup)
            if source != old_fd or alias == old_fd or alias >= 1 << 31:
                raise ValueError("missing original descriptor duplicate")
            expected_seeks.insert(2, (alias, 0, 8))
            expected_seeks.insert(5, (alias, 0, 24))
            expected_reads = [8, 8]
            alias_lifetime, _ = log.split(b"KEEP alias cursor=24 closed=1")
            if re.findall(
                f"TRACE t=1 a={abi.read} b={alias:#x} c=0x[0-9a-f]+ d=0x([0-9a-f]+)".encode(),
                alias_lifetime,
            ) != [b"8"]:
                raise ValueError("missing read through alias")
            ordered(
                alias_lifetime,
                f"TRACE t=1 a={abi.dup} b={old_fd:#x} ".encode(),
                b"KEEP B open",
                b"HANDOFF B A-disconnected",
                b"KEEP replacement first-read=8",
                f"TRACE t=1 a={abi.read} b={alias:#x} ".encode(),
                f"TRACE t=1 a={abi.close} b={alias:#x} ".encode(),
            )
            ordered(after, b"KEEP alias cursor=24 closed=1", b"KEEP HTTP reused")
            details["alias_fd"] = alias
        if seeks != expected_seeks:
            raise ValueError("lost Linux file cursor")
        if [n for fd, _, n in calls(1, abi.read) if fd == old_fd] != expected_reads:
            raise ValueError("missing retained Linux descriptor reads")
        opens = calls(1, abi.openat)
        if blocked:
            # This probe only uses openat. Reject alternate open,
            # dup, fcntl or close_range calls that could recycle an FD.
            if calls(1, *abi.aliases) or (not wire and calls(1, abi.dup)):
                raise ValueError("unexpected descriptor manipulation")
            if cold:
                [(_, name, cold_fd)] = opens[1:2]
                if cold_fd != 5 or name == opens[0][1]:
                    raise ValueError("expected second Linux file")
                opens = opens[:1] + opens[2:]
                [(fd, _, n)] = calls(1, abi.pread)
                if fd != cold_fd or n != 4096:
                    raise ValueError("cold read returned wrong page")
                [inode] = re.findall(rb"COLD B metadata inode=(\d+) volume=40", log)
                digest = hashlib.sha256(bytes(i % 251 for i in range(16384, 20480))).hexdigest()
                probe = f"TRACE t=1 a={abi.openat} b=0xffffffffffffff9c c={name:#x} d=0x5".encode()
                fetched = f"COLD B fetched inode={int(inode)} volume=42 offset=16384 bytes=4096 A-link=none sha256={digest}".encode()
                ordered(
                    log,
                    b"COLD B metadata",
                    probe,
                    b"KEEP B open",
                    b"HANDOFF B A-disconnected",
                    b"KEEP B flushed",
                    b"COLD B trap tid=1 fd=5 offset=16384 bytes=4096",
                    fetched,
                    f"TRACE t=1 a={abi.pread} b=0x5 ".encode(),
                    b"KEEP cold pread verified=4096",
                    b"KEEP HTTP fresh 206",
                )
                held = log.split(probe)[1].split(f"TRACE t=1 a={abi.pread} b=0x5 ".encode())[0]
                if re.search(f"TRACE t=1 a=(?:{abi.cold_access}) b=0x5 ".encode(), held):
                    raise ValueError("cold FD accessed or closed early")
                details["cold_page"] = dict(
                    inode=int(inode), fd=cold_fd, offset=16384, bytes=n, sha256=digest
                )
            [(base, path, fd), (base2, path2, create), (base3, path3, fresh)] = opens
            if not (
                path == path2 == path3
                and base == base2 == base3
                and fd == old_fd
                and old_fd not in (create, fresh)
            ):
                raise ValueError("wrong replacement descriptors or pathname")
            if calls(1, abi.renameat) != [(base, path, 0)]:
                raise ValueError("failed rename")
            if (
                f"TRACE t=1 a={abi.close} b={old_fd:#x} ".encode()
                in log.split(b"KEEP PASS new-connection")[0]
            ):
                raise ValueError("retained file closed")
            changed, _ = after.split(b"KEEP replacement first-read=8")
            ops = [
                (int(n), int(x, 16), int(result, 16))
                for n, x, result in re.findall(
                    f"TRACE t=1 a=({abi.openat}|{abi.renameat}|{abi.write}|{abi.sync}|{abi.close}|{abi.read}) b=0x([a-f0-9]+) c=0x[a-f0-9]+ d=0x([a-f0-9]+)".encode(),
                    changed,
                )
            ]
            if ops[ops.index((abi.renameat, base, 0)) :] != [
                (abi.renameat, base, 0),
                (abi.openat, base, create),
                (abi.write, create, 8),
                (abi.close, create, 0),
                (abi.openat, base, fresh),
                (abi.read, fresh, 8),
                (abi.close, fresh, 0),
            ]:
                raise ValueError("unexpected replacement access")
            details["first_open_fd"] = fresh
        if (not blocked and [d for _, _, d in opens] != [old_fd]) or [
            n for fd, _, n in calls(1, abi.write) if fd == old_fd
        ] != [8]:
            raise ValueError("expected one open and one write on the retained file")
        details["retained_fd"] = old_fd
        parallel = re.findall(rb"LINUX local tid=(\d+) while pending tid=(\d+) seq=(\d+)", first)
        [last] = map(int, re.findall(rb"KEEP aio returned tid=\d+ seq=(\d+)", first))
        if not parallel or any(
            int(t) != worker or int(remote_tid) != thread or not 1 <= int(seq) <= last
            for t, remote_tid, seq in parallel
        ):
            raise ValueError("no same-process worker during remote aio")
        details["local_while_pending"] = len(parallel)
        details["remote_traps"] = last
    return dict(
        master=int(master),
        worker=worker,
        thread=thread,
        sockets=expected,
        files=files,
        **details,
        operation="sendfile" if sendfile else "pread64",
        bytes=[n for _, _, n in reads],
    )


def verify(folder, record, *, details=None):
    logs = [(folder / f"fresh-{i}.log").read_bytes() for i in (1, 2, 3)]
    return verify_serial(logs, record, details=details)


def verify_wait_owner(a, b):
    """Correlate application operations, not the retry's Portal envelope."""

    def extract(pattern, log):
        return [tuple(map(int, row)) for row in re.findall(pattern + rb"\r?\n", log)]

    registrations = extract(rb"GLENDA:WAIT admitted key=(\d+) op=(\d+) tid=(\d+) budget=(\d+)", a)
    budgets = [90_000_000_000, 50_000_000, 120_000_000_000, 20_000_000_000]
    if [(i, t, n) for i, _, t, n in registrations] != [
        (i, 3 if i < 3 else 4, n) for i, n in enumerate(budgets)
    ]:
        raise ValueError("source registrations")
    waits = [op for _, op, _, _ in registrations]
    if sorted(set(waits)) != waits or not 1 <= waits[0] <= 1024:
        raise ValueError("wait identity")
    before, after = b.split(b"HANDOFF B A-disconnected")
    delivery = rb"GLENDA:WAIT delivered op=(\d+) tid=(\d+) result=(-?\d+)"
    # The first two calls share a TID. The surviving calls do not:
    # either child's delivery can run first after A is disconnected.
    if extract(delivery, before) != [(waits[0], 3, 0), (waits[1], 3, -110)] or sorted(
        extract(delivery, after)
    ) != [(waits[2], 3, 0), (waits[3], 4, -110)]:
        raise ValueError("one delivery per original wait")
    seal = extract(rb"GLENDA:WAIT sealed key=(\d+) op=(\d+) remaining=(\d+) old-expiry=denied", a)
    active = extract(
        rb"GLENDA:WAIT active key=(\d+) op=(\d+) owner=2 version=2 remaining=(\d+)", before
    )
    if len(seal) != 2 or len(active) != 2:
        raise ValueError("missing cut")
    for i, (old, new) in enumerate(zip(seal, active), 2):
        if old[:2] != (i, waits[i]) or old[:2] != new[:2] or not 0 < new[2] < old[2] < budgets[i]:
            raise ValueError("wrong owner, wait or remaining budget")
    wake = rb"GLENDA:WAIT wake owner=(\d+) key=(\d+) wait=(\d+) op=(\d+) count=(\d+) state=(\d+)"
    expected = {op: (i, 1) for i, op in enumerate(waits)}
    # A ready store is not a WAIT registration. Every earlier WAKE
    # must return zero and retain its own replayable serial on B.
    prior, _, later = a.partition(b"GLENDA:WAIT admitted")
    empty = extract(rb"GLENDA:WAIT empty owner=1 key=0 op=(\d+) count=(\d+)", prior)
    if (
        empty != [(i, 0) for i in range(1, waits[0])]
        or prior.count(b"WAIT empty") != len(empty)
        or b"WAIT empty" in later + b
    ):
        raise ValueError("wrong pre-registration wake")
    expected.update({op: (0, 0) for (op, _) in empty})
    for owner, log in [(1, a), (2, after)]:
        got = extract(wake, log)
        first = (owner - 1) * 2
        if [(o, i, w, n, s) for o, i, w, _, n, s in got] != [
            (owner, first, waits[first], 1, 3),
            (owner, first, waits[first], 0, 3),
            (owner, first + 1, waits[first + 1], 0, 5),
        ]:
            raise ValueError("wake and expiry competition")
        for _, i, w, op, n, state in got:
            if op <= w or op in expected:
                raise ValueError("reused operation")
            expected[op] = (i, state)
    receipts = extract(rb"GLENDA:WAIT receipt key=(\d+) op=(\d+) replay=match state=(\d+)", b)
    if (
        sorted(expected) != list(range(1, len(expected) + 1))
        or [(i, op, state) for op, (i, state) in sorted(expected.items())] != receipts
    ):
        raise ValueError("missing or changed wait receipt")
    ordered(
        a,
        b"WAIT sealed key=2",
        b"WAIT sealed key=3",
        b"KEEP A yielded blocked",
        b"LINUX retired node=1",
    )
    ordered(
        before,
        b"KEEP source wake=1 timeout=1",
        b"WAIT prepared count=2 seal-replay=match",
        b"WAIT active key=2",
        b"WAIT active key=3",
        b"KEEP aio returned",
    )
    ordered(after, b"KEEP target wake=1 timeout=1", b"KEEP wake shared=1")
    if b"WAIT active" in a or b"WAIT admitted" in b or b"WAIT wake" in before:
        raise ValueError("wrong wait authority")
    return dict(
        operations=waits,
        tid=[r[2] for r in registrations],
        budget_ns=budgets,
        sealed_ns=[s[2] for s in seal],
        active_ns=[s[2] for s in active],
        outcomes=[0, -110, 0, -110],
        replays=len(receipts),
        **({"empty_wakes": len(empty)} if empty else {}),
    )


def verify_wire(log, records, tcp, waits):
    if __package__:
        from .keeper_wire import request, validate
    else:
        from keeper_wire import request, validate
    if len(records) != 3 or len({x["nonce"] for x in records}) != 3:
        raise ValueError("expected three distinct requests")
    messages = []
    connections = []
    prefixes = []
    for i, entry in enumerate(records):
        nonce = entry["nonce"]
        if not re.fullmatch(r"[a-f0-9]{32}", nonce):
            raise ValueError("bad client nonce")
        req = request(i, nonce)
        raw = entry["response"].encode("ascii")
        connections.append(validate(i, nonce, raw))
        req_hash = hashlib.sha256(req).hexdigest()
        response_hash = hashlib.sha256(raw).hexdigest()
        messages.append(dict(request=req_hash, response=response_hash, bytes=len(raw)))
        prefixes.append(
            f"WIRE message step={i} tcp={tcp[i // 2]} request={req_hash} response={response_hash} bytes={len(raw)}".encode()
        )
    if connections[0] != connections[1] or connections[2] == connections[0]:
        raise ValueError("unexpected Nginx connection IDs")
    prefix = request(1, records[1]["nonce"])[:-20]
    [(epoch, accept, send)] = re.findall(
        rb"WIRE peek tcp=%d bytes=%d digest=%s epoch=(\d+) accept=(\d+) send=(\d+)"
        % (tcp[0], len(prefix), hashlib.sha256(prefix).hexdigest().encode()),
        log,
    )
    if int(epoch) == 0 or int(send) <= int(accept):
        raise ValueError("bad stream operation IDs")
    ordered(
        log,
        prefixes[0],
        b"WIRE peek tcp=",
        b"KEEP B open",
        b"HANDOFF B A-disconnected",
        f"WIRE input tcp={tcp[0]} prefix={len(prefix)} eof=1".encode(),
        prefixes[1],
        b"WIRE check epoch=" + epoch + b" op=" + accept + f" value={tcp[0]} checks=2".encode(),
        b"WIRE check epoch="
        + epoch
        + b" op="
        + send
        + f" value={messages[0]['bytes']} checks=2".encode(),
        f"WIRE wait op={waits['operations'][2]} state=3 checks=2".encode(),
        f"WIRE wait op={waits['operations'][3]} state=5 checks=2".encode(),
        b"KEEP B flushed",
        prefixes[2],
        b"KEEP B new",
    )
    if (
        log.count(b"WIRE message ") != 3
        or log.count(b"WIRE check ") != 2
        or log.count(b"WIRE wait ") != 2
    ):
        raise ValueError("unexpected HTTP or repeated result receipts")
    return dict(
        messages=messages,
        connections=connections,
        half_close=True,
        prefix_bytes=len(prefix),
        epoch=int(epoch),
        accept=int(accept),
        send=int(send),
    )


def verify_serial(logs, record, *, details=None):
    abi = syscalls(record["arch"])
    # All three guests use the same ISA. Bind it before interpreting raw
    # trace numbers, including the three ISAs sharing asm-generic.
    if any(
        re.findall(rb"GLENDA:NATIVE machine=(\d+) ", log) != [str(abi.machine).encode()]
        for log in logs
    ):
        raise ValueError("wrong guest architecture")
    a, b, c = logs
    if any(
        marker in log
        for log in logs
        for marker in [
            b"GLENDA:NODE failure",
            b"GLENDA:FAIL",
            b"KEEP FAIL",
            b"GLENDA:LINUX error",
        ]
    ):
        raise ValueError("guest failure")
    if b"GLENDA:LINUX" in c or b"Starting PID 1" in a + c:
        raise ValueError("extra Linux instance")
    ordered(
        a,
        b"HANDOFF A COMMIT old-flush=denied",
        b"HANDOFF A ready-to-stop volume-only",
        b"reports=2 passes=2 local-services=3",
        b"GLENDA:NODE completed id=1",
    )
    ordered(c, b"KEEP C stream listener=8080", b"HANDOFF C writer=B volume=42 mount=8")
    ordered(
        b,
        b"Starting PID 1",
        b"KEEP B open",
        b"HANDOFF B active mount=8 volume=42 waiting-for-A",
        b"HANDOFF B old-result mount=8 volume=42",
        b"HANDOFF B A-disconnected ext4 read-write-sync-reopen",
        *([] if record.get("remote_aio") else [b"KEEP open offset=8"]),
        b"KEEP B flushed",
        b"KEEP same-fd offset=24",
        b"KEEP PASS new-connection",
        b"LINUX relay retired node=2",
        b"KEEP B new",
        b"GLENDA:NODE completed id=2",
    )
    old, flushed, new = re.findall(rb"GLENDA:KEEP B (?:open|flushed|new) tcp=(\d+) inode=(\d+)", b)
    if (
        old != flushed
        or old[0] == new[0]
        or old[1] != new[1]
        or b"old-flush=denied inode=" + old[1] + b" offset=8" not in a
        or b"sync-reopen inode=" + old[1] + b" offset=16" not in b
    ):
        raise ValueError("file or stream identity changed")
    blocked = record.get("blocked", False)
    if record.get("wait_owner"):
        if not blocked:
            raise ValueError("missing blocked wait deployment")
        owner = verify_wait_owner(a, b)
        if details is not None:
            details["wait_owner"] = owner
    elif b"GLENDA:WAIT admitted" in a:
        raise ValueError("unrecorded wait owner")
    if blocked:
        if not record.get("remote_aio"):
            raise ValueError("missing blocked deployment")
        [(prior, replacement)] = re.findall(
            rb"KEEP B renamed old=(\d+) new=(\d+) old-read=16 new-read=8", b
        )
        if old[1] != prior or int(replacement) == int(prior):
            raise ValueError("same-name replacement identity")
        ordered(
            b,
            f"TRACE t=1 a={abi.mmap} b=0x3100000 c=0x1000 d=0x3100000".encode(),
            f"TRACE t=1 a={abi.clone} b=0x11 c=0x0 d=0x2".encode(),
            b"HANDOFF B A-disconnected",
            b"KEEP B renamed",
            b"KEEP replacement first-read=8",
            f"TRACE t=2 a={abi.futex} b=0x3000000 c=0x0 d=0x0".encode(),
            b"KEEP B copied tid=2 address=0x3100000",
            b"KEEP private parent=17 child=23",
            b"KEEP wake shared=1",
            b"KEEP B synced old=" + prior + b" offset=24",
            b"KEEP B flushed",
        )
        if details is not None:
            details["replacement_inode"] = int(replacement)
            details["post_stop_cow"] = dict(tid=2, address="0x3100000", parent=17, child=23)
    if record.get("direct_sockets"):
        if "http_wire" not in record:
            raise ValueError("missing direct HTTP")
        ids = [int(old[0]), int(new[0])]
        pairs = [record["before_stop"]["client"], record["after_stop"]["new"]]
        offers = [
            f"PROXY offer tcp={tcp} peer={ip}:{port}".encode()
            for tcp, (ip, port) in zip(ids, pairs)
        ]
        [(listener, first, second)] = re.findall(
            rb"PROXY state=65 tcp=0 handle=(\d+).*?PROXY state=70 tcp=%d handle=(\d+).*?PROXY state=70 tcp=%d handle=(\d+)"
            % tuple(ids),
            b,
            re.S,
        )
        handles = list(map(int, (listener, first, second)))
        if (
            len(set(handles)) != 3
            or min(handles) <= 0
            or b.count(b"GLENDA:PROXY ") != 7
            or [int(id) for id in re.findall(rb"PROXY tcp=(\d+) nodelay=1", b)] != ids
        ):
            raise ValueError("stream handles")
        ordered(
            b,
            b"PROXY state=65",
            offers[0],
            b"WIRE message step=0",
            b"HANDOFF B A-disconnected",
            b"WIRE message step=1",
            b"PROXY state=70 tcp=" + old[0],
            b"KEEP B flushed",
            offers[1],
            b"WIRE message step=2",
            b"KEEP HTTP graceful",
            b"PROXY state=70 tcp=" + new[0],
        )
        if details is not None:
            details["proxy"] = dict(handles=handles, peers=pairs)
    elif b"GLENDA:PROXY " in b:
        raise ValueError("unrecorded direct sockets")
    if "http_wire" in record:
        if not record.get("wait_owner"):
            raise ValueError("wrong HTTP binding")
        wire = verify_wire(b, record["http_wire"], [int(old[0]), int(new[0])], owner)
        if details is not None:
            details["wire"] = wire
    elif b"GLENDA:WIRE " in b:
        raise ValueError("missing raw HTTP records")
    if "sendfile" in record:
        http = verify_http(
            b,
            record["sendfile"],
            abi,
            record.get("remote_aio", False),
            blocked,
            record.get("wait_owner", False),
            "http_wire" in record,
            record.get("direct_sockets", False),
        )
        if details is not None:
            details["nginx"] = http
    elif b"KEEP HTTP" in b:
        raise ValueError("unrecorded HTTP trial")
    task = None
    if record.get("remote_aio"):
        if not record["worker"] or "sendfile" not in record:
            raise ValueError("missing remote aio deployment")
        # Linux can log the cursor before the controller releases the
        # buffered sendfile response. The second command still comes from
        # the host only after both A processes have exited.
        ordered(b, b"KEEP HTTP first 206", b"KEEP open offset=8", b"KEEP wake shared=1")
        task = http["thread"]
        [(tid, epoch)] = re.findall(rb"LINUX thread tid=(\d+) epoch=(\d+)", b)
        if (
            int(tid) != task
            or int(epoch) == 0
            or re.findall(rb"LINUX executor epoch=(\d+)", a) != [epoch]
        ):
            raise ValueError("aio execution identity")
        traps = re.findall(rb"REMOTE syscall tid=(\d+) seq=(\d+) nr=(\d+)", a)
        if not traps or [(t, int(n)) for t, n, _ in traps] != [
            (tid, i + 1) for i in range(len(traps))
        ]:
            raise ValueError("aio execution sequence")
        layouts = re.findall(rb"LINUX cohort stopped roots=(\d+) promoted=(\d+)", b)
        imports = re.findall(rb"LINUX cohort validated pages=(\d+)", a)
        if (
            not layouts
            or len(imports) != len(layouts)
            or int(layouts[0][0]) < 4
            or int(layouts[0][1]) == 0
        ):
            raise ValueError("cohort stop or import")
        if any(int(count) == 0 for count in imports):
            raise ValueError("empty Linux mapping import")
        http["cohorts"] = [
            dict(roots=int(roots), promoted=int(promoted), imported=int(count))
            for (roots, promoted), count in zip(layouts, imports)
        ]
        http["remote_syscalls"] = [int(n) for _, _, n in traps]
        io = abi.sendfile if record["sendfile"] else abi.pread
        tail = [io, abi.write, abi.futex] if blocked else [io, abi.write]
        if http["remote_syscalls"][-len(tail) :] != tail:
            raise ValueError("missing remote file and notification traps")
        ordered(
            a,
            b"LINUX executor epoch=",
            *(
                [
                    f"REMOTE syscall tid={task} seq={len(traps)} nr={abi.futex}".encode(),
                    f"KEEP A yielded blocked tid={task} seq={len(traps)} pc={http['restart_pc']}".encode(),
                ]
                if blocked
                else []
            ),
            f"LINUX retired node=1 seq={len(traps)}".encode(),
            b"HANDOFF A COMMIT",
        )
        ordered(
            b,
            f"KEEP aio returned tid={task} seq={len(traps)} dispatch={'blocked' if blocked else 'write'}".encode(),
            b"KEEP B open",
            b"HANDOFF B A-disconnected",
            b"KEEP wake shared=1 duplicate=0",
            b"KEEP HTTP reused 206",
        )
    elif record["worker"]:
        [(owner, epoch)] = re.findall(rb"REMOTE clone pid=1 tid=(\d+) epoch=(\d+)", b)
        if re.findall(rb"LINUX executor epoch=(\d+)", a) != [epoch] or int(epoch) == 0:
            raise ValueError("CPU epoch changed")
        nr = abi.read
        [(tid, syscall)] = re.findall(rb"REMOTE syscall tid=(\d+) seq=1 nr=(\d+)", a)
        if owner != tid or int(tid) <= 1 or int(syscall) != nr or a.count(b"REMOTE syscall") != 1:
            raise ValueError("expected clone child at read")
        ordered(
            a,
            b"shared file admitted",
            b"REMOTE syscall",
            b"shared file retired",
            b"LINUX retired node=1 seq=1",
            b"HANDOFF A COMMIT",
        )
        ordered(
            b,
            b"shared file admitted",
            b"KEEP CPU returned tid=" + tid + b" seq=1 dispatch=read",
            b"KEEP child resumed on B",
            b"KEEP B open",
            b"HANDOFF B A-disconnected ext4 read-write-sync-reopen",
            b"KEEP wake private=1 shared=1 duplicates=0 read=8",
            b"KEEP B flushed",
            b"shared file retired",
            b"LINUX relay retired",
        )
        task = int(tid)
    elif b"REMOTE syscall" in a + b:
        raise ValueError("unexpected remote worker")
    return dict(
        arch=record["arch"],
        profile=record["profile"],
        remote_tid=task,
        inode=int(old[1]),
        tcp=[int(old[0]), int(new[0])],
        logs=[hashlib.sha256(log).hexdigest() for log in logs],
    )


def replay(folder):
    raw = (folder / "membership.json").read_bytes()
    record = json.loads(raw)
    details = {}
    receipt = verify(folder, record, details=details)
    if receipt != record["receipts"]:
        raise ValueError("changed guest receipts")
    before, after = record["before_stop"], record["after_stop"]
    if (
        before["peer"] != ["10.65.0.3", 8080]
        or before["client"] != after["old"]
        or after["old"] == after["new"]
    ):
        raise ValueError("client socket mismatch")
    stopped = record["stopped"]
    if len(stopped) != 2 or len({pid for pid, code in stopped if pid > 1 and code == 0}) != 2:
        raise ValueError("source removal")
    rxe = record["rxe"]
    phases = rxe["phases"]
    if not rxe["source_adapter_stopped"] or set(phases["final"]) != {"2", "3"}:
        raise ValueError("source RNIC still present")
    expected = hashlib.sha256(b"Glenda-AGlenda-BLinux-B!" + b"a" * 4072).hexdigest()
    if record["handoff_sha256"] != expected:
        raise ValueError("volume contents")
    if record.get("blocked"):
        digest = hashlib.sha256(b"Fresh-C!").hexdigest()
        if record["replacement_sha256"] != digest:
            raise ValueError("replacement contents")
        receipt["replacement_sha256"] = digest
    delta = []
    for node, peer in (("2", "3"), ("3", "2")):

        def completions(phase):
            return phases[phase][node]["lanes"][peer + ".1"]

        for k in ("send", "recv"):
            n = completions("final")[k] - completions("before-stop")[k]
            if n < 0 or (n > 0) != (record["profile"] == 1):
                raise ValueError("surviving transport")
            delta.append(n)
    receipt.update(details)
    if record.get("remote_aio"):
        kernels = []
        for node in (1, 2, 3):
            build = (folder / f"build-fresh-{node}.log").read_bytes()
            [kernel] = re.findall(rb"kernel FatELF SHA-256 ([0-9a-f]{64})", build)
            kernels.append(kernel.decode())
        if len(set(kernels)) != 1:
            raise ValueError("different kernels in one aio trial")
        receipt["kernel_sha256"] = kernels[0]
        receipt["post_stop_wake"] = dict(shared=1, shared_duplicates=0, aio_private=1)
    elif record["worker"]:
        receipt["post_stop_wake"] = dict(private=1, shared=1, duplicates=0, read=8)
    return dict(
        **receipt,
        epoch=record["online"],
        connections=after,
        disconnected_send_recv=delta,
        file_sha256=expected,
        membership_sha256=hashlib.sha256(raw).hexdigest(),
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reports", nargs="+", type=Path)
    args = parser.parse_args()
    print(
        json.dumps(
            [replay(folder) for folder in args.reports],
            indent=2,
        )
    )
