"""Replay the three authenticated-root guests' serial receipts for Linux handoff."""

import argparse
import hashlib
import json
from pathlib import Path
import re


def ordered(data, *patterns):
    position = 0
    for pattern in patterns:
        if data.count(pattern) != 1 or (position := data.find(pattern, position)) < 0:
            raise ValueError(f"missing, duplicated or reordered {pattern!r}")
        position += len(pattern)


def verify_http(log, sendfile):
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

    [returned] = map(int, re.findall(rb"KEEP CPU returned tid=(\d+)", log))
    first, after = log.split(b"HANDOFF B A-disconnected")
    read = rb"TRACE t=%d a=0 b=0x([a-f0-9]+) c=0x([a-f0-9]+) d=0x8\r?\n" % returned
    [(file_fd, buf)] = re.findall(read, first)
    if re.findall(read, after) != [(file_fd, buf)] or len(calls(returned, 0)) != 2:
        raise ValueError("returned thread lost the original descriptor or read buffer")
    for source, target, flags, waiter in [
        (0x3000000, 0x3000004, 0, 2),
        (0x200000C, 0x2000010, 128, returned),
    ]:
        moved = f"TRACE t=1 a=202 b={source:#x} c={flags | 4:#x} d=0x1".encode()
        wake = f"TRACE t=1 a=202 b={target:#x} c={flags | 1:#x} d=".encode()
        waited = f"TRACE t={waiter} a=202 b={source:#x} c={flags:#x} d=0x0".encode()
        ordered(first, moved, b"KEEP B open")
        ordered(after, wake + b"0x1", wake + b"0x0", b"KEEP wake private")
        ordered(after, waited, b"KEEP wake private")
    worker = int(worker)
    [(flags, _, thread)] = calls(worker, 56)
    if not flags & 0x10000 or thread == worker or not calls(worker, 232, 281):
        raise ValueError("missing Nginx thread or epoll")
    sockets = [fd for _, _, fd in calls(worker, 288) if fd < 1 << 31]
    if len(set(sockets)) != 2 or len(sockets) != 2:
        raise ValueError("expected exactly two accepts by the same worker")
    expected = [sockets[0], sockets[0], sockets[1]]
    reads = calls(thread, 40 if sendfile else 17)
    if [n for _, _, n in reads] != [8, 8, 8] or calls(thread, 17 if sendfile else 40):
        raise ValueError("wrong aio path or byte count")
    files = [c if sendfile else b for b, c, _ in reads]
    opened = [fd for _, _, fd in calls(worker, 2, 257)]
    if opened[-3:] != files:
        raise ValueError("aio file descriptor mismatch")
    writes = reads if sendfile else calls(worker, 20)
    if [fd for fd, _, _ in writes] != expected:
        raise ValueError("original and fresh Nginx TCP sockets")
    events = {fd for _, _, fd in calls(worker, 290)}
    if [n for fd, _, n in calls(thread, 1) if fd in events] != [8, 8, 8]:
        raise ValueError("aio eventfd notifications")
    return dict(
        master=int(master),
        worker=worker,
        thread=thread,
        sockets=expected,
        files=files,
        returned_fd=int(file_fd, 16),
        operation="sendfile" if sendfile else "pread64", bytes=[n for _, _, n in reads],
    )


def verify(folder, record):
    a, b, c = logs = [(folder / f"fresh-{i}.log").read_bytes() for i in (1, 2, 3)]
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
        b"KEEP open offset=8",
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
    if "sendfile" in record:
        verify_http(b, record["sendfile"])
    elif b"KEEP HTTP" in b:
        raise ValueError("unrecorded HTTP trial")
    task = None
    if record["worker"]:
        [(owner, epoch)] = re.findall(rb"REMOTE clone pid=1 tid=(\d+) epoch=(\d+)", b)
        if re.findall(rb"LINUX executor epoch=(\d+)", a) != [epoch] or int(epoch) == 0:
            raise ValueError("CPU epoch changed")
        nr = 0 if record["arch"] == "x86_64" else 63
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
    receipt = verify(folder, record)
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
    delta = []
    for node, peer in (("2", "3"), ("3", "2")):

        def completions(phase):
            return phases[phase][node]["lanes"][peer + ".1"]

        for k in ("send", "recv"):
            n = completions("final")[k] - completions("before-stop")[k]
            if n < 0 or (n > 0) != (record["profile"] == 1):
                raise ValueError("surviving transport")
            delta.append(n)
    if "sendfile" in record:
        receipt["nginx"] = verify_http((folder / "fresh-2.log").read_bytes(), record["sendfile"])
    if record["worker"]:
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
