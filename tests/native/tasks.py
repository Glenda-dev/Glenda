#!/usr/bin/env python3
"""Join Nginx's own debug task IDs with Glenda B2 and event-loop evidence.

Use the serial HTTP diagnostic run. B2 sequence numbers are local observations,
not application Op numbers. An epoll dispatch may serve multiple tasks.
"""
import argparse
import json
from pathlib import Path
import re

HEADER = re.compile(r"\[debug\] (\d+)#(\d+): (?:\*(\d+) )?(.*)")
B2 = re.compile(r"native B2 seq=(\d+) pid=(\d+) tid=(\d+) handle=(\d+) op=(\d+) "
                r"n=\d+ fd=(\d+) business=0 value=(0x[0-9a-f]+) blocked=false")
READ = re.compile(r"thread read: (\d+), [^,]+, (\d+), (\d+)")
TRANSFER = re.compile(r"linux sendfile thread: (\d+), (\d+), (\d+)")
PROGRESS = re.compile(r"(pread|sendfile): (\d+) \(err: 0\) of (\d+) @(\d+)")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def inspect(lines, worker=2, sendfile=False):
    tasks = {}
    accepted = {}
    requests = {}
    operation = "sendfile" if sendfile else "pread"
    issue = TRANSFER if sendfile else READ
    current = {}
    completed = {}
    dispatch = None
    notify = None
    reader = None
    sends = {}
    epoll = None
    handler = None
    for line_no, line in enumerate(lines, 1):
        if match := B2.search(line):
            seq, pid, tid, handle, method, fd, value = (int(x, 0) for x in match.groups())
            if pid != worker or not value:
                continue
            if (handle, method) == (8, 10):
                notify = value
            if handle != 5:
                continue
            if method == (12 if sendfile else 9) and tid in current:
                row = current[tid]
                require("provider_seq" not in row, f"multiple provider reads at {line_no}")
                row.update(provider_seq=seq, method=operation, file=fd, prefix=value)
            if method == 2 and fd == notify and value == 8 and tid in completed:
                row = completed.pop(tid)
                row.update(notify_seq=seq)
            if method == 11 and tid == worker:
                sends[value] = (seq, fd)
            continue

        match = HEADER.search(line)
        if not match or int(match[1]) != worker:
            continue
        tid = int(match[2])
        connection = int(match[3] or 0)
        msg = match[4].strip()
        if m := re.search(r"accept: .* fd:(\d+)", msg):
            accepted[connection] = int(m[1])
        elif m := re.search(r'http request line: "GET ([^ ]+)', msg):
            requests[connection] = m[1]
        elif m := issue.search(msg):
            reader = (connection, *map(int, m.groups()))
        elif m := re.search(r'task #(\d+) added to thread pool "files"', msg):
            task = int(m[1])
            row = tasks.setdefault(task, {"id": task})
            require(tid == worker and "queued" not in row and reader, f"bad post at {line_no}")
            require(reader[0] in accepted and reader[0] in requests, f"unknown connection at {line_no}")
            row.update(queued=line_no, connection=reader[0], request=reader[1:],
                       socket=accepted[reader[0]], path=requests[reader[0]])
            reader = None
        elif m := re.search(r'run task #(\d+) in thread pool "files"', msg):
            task = int(m[1])
            row = tasks.setdefault(task, {"id": task})
            require(tid != worker and tid not in current and "run" not in row,
                    f"duplicate or inline file task at {line_no}")
            row.update(thread=tid, run=line_no)
            current[tid] = row
        elif m := PROGRESS.search(msg):
            require(m[1] == operation, f"unrequested file method at {line_no}")
            require(tid in current, f"unassigned provider result at {line_no}")
            row = current[tid]
            prefix, count, offset = map(int, m.groups()[1:])
            require(0 < prefix <= count and row.get("prefix") == prefix,
                    f"uncorroborated file result at {line_no}")
            row.update(offset=offset, count=count)
        elif m := re.search(r'complete task #(\d+) in thread pool "files"', msg):
            row = current.pop(tid, {})
            require(row.get("id") == int(m[1]) and "offset" in row,
                    f"unexpected completion at {line_no}")
            completed[tid] = row
            row.update(done=line_no)
        elif m := re.search(r"epoll: fd:(\d+) ev:([0-9A-Fa-f]+)", msg):
            if tid == worker and int(m[1]) == notify and int(m[2], 16) & 1:
                epoll = line_no
        elif msg.startswith("thread pool handler"):
            require(tid == worker and epoll, f"missing eventfd edge at {line_no}")
            handler, epoll = (line_no, epoll), None
        elif m := re.search(r"run completion handler for task #(\d+)", msg):
            row = tasks.get(int(m[1]), {})
            require(tid == worker and handler and "done" in row and "dispatch" not in row,
                    f"unknown or duplicate completion at {line_no}")
            row.update(dispatch=line_no, handler=handler[0], epoll=handler[1])
            if sendfile:
                row.update(sent=row["prefix"])
            else:
                dispatch = row
        elif (m := re.search(r"writev: (\d+) of (\d+)", msg)) and dispatch:
            value = int(m[1])
            if value and connection == dispatch.get("connection"):
                require(value in sends, f"missing provider write at {line_no}")
                seq, fd = sends.pop(value)
                require(dispatch["socket"] == fd, f"changed client FD at {line_no}")
                dispatch.update(writev_seq=seq, sent=value)
                dispatch = None

    require(tasks and notify is not None, "missing targeted Nginx and B2 debug evidence")
    ordered = sorted(tasks.values(), key=lambda row: row["id"])
    for row in ordered:
        required = {"queued", "provider_seq", "notify_seq", "dispatch", "sent"}
        if not sendfile:
            required.add("writev_seq")
        require(required <= row.keys(), f"incomplete trace {row}")
        require(row["request"] == (row["file"], row["count"], row["offset"]),
                f"file or range mismatch {row}")
        require(row["connection"] and row["run"] < row["done"] < row["dispatch"]
                and row["provider_seq"] < row["notify_seq"], f"invalid ordering {row}")
    require(len({row["thread"] for row in ordered}) >= 2, "only one pool thread observed")
    return {"worker": worker, "eventfd": notify, "tasks": ordered}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("log", type=Path)
    parser.add_argument("--worker", type=int, default=2)
    parser.add_argument("--sendfile", action="store_true")
    args = parser.parse_args()
    with args.log.open(errors="replace") as records:
        print(json.dumps(inspect(records, args.worker, args.sendfile), indent=2))
