"""Verify the real aio receipts, then corrupt one observation in memory per check."""

import argparse
import json
from pathlib import Path
import re

from keeper_evidence import replay, verify_serial, syscalls


def negative(folder):
    report = replay(folder)
    record = json.loads((folder / "membership.json").read_bytes())
    if not record.get("remote_aio"):
        raise ValueError("expected --remote-aio reports")
    logs = [(folder / f"fresh-{i}.log").read_bytes() for i in (1, 2, 3)]
    info = report["nginx"]
    worker, thread = info["worker"], info["thread"]
    abi = syscalls(record["arch"])
    source = abi.sendfile if record["sendfile"] else abi.pread
    first, after = logs[1].split(b"HANDOFF B A-disconnected")
    rejected = []

    def check(label, node, altered):
        trial = logs.copy()
        if trial[node] == altered:
            raise AssertionError(f"{label}: marker missing")
        trial[node] = altered
        try:
            verify_serial(trial, record)
        except ValueError:
            rejected.append(label)
            return
        raise AssertionError(f"{label}: accepted")

    a, b, c = logs
    check("extra Linux", 2, c + b"Starting PID 1")
    [epoch] = re.findall(rb"executor epoch=(\d+)", a)
    check(
        "stale epoch",
        0,
        a.replace(b"executor epoch=" + epoch, f"executor epoch={int(epoch) - 1}".encode()),
    )
    check("lost CPU trap", 0, a.replace(f" nr={source}".encode(), b" nr=0", 1))
    check(
        "duplicate retirement", 0, a + f"LINUX retired node=1 seq={info['remote_traps']}".encode()
    )
    check("lost manifest", 0, a.replace(b"cohort validated", b"cohort rejected"))
    check("no local execution", 1, b.replace(b"LINUX local", b"Linux skipped"))
    check("worker restart", 1, b + f"3#3: start worker process {worker + 1}".encode())
    check(
        "missing eventfd", 1, b.replace(f"TRACE t={thread} a={abi.write} ".encode(), b"missing ", 1)
    )
    check(
        "lost accept", 1, b.replace(f"TRACE t={worker} a={abi.accept4} ".encode(), b"missing ", 1)
    )
    check(
        "lost retained descriptor",
        1,
        b.replace(f"TRACE t=1 a={abi.openat} ".encode(), b"missing ", 1),
    )
    check(
        "no private wait",
        1,
        first.replace(f"TRACE t={thread} a=1013 b={abi.futex:#x}".encode(), b"missing")
        + b"HANDOFF B A-disconnected"
        + after,
    )

    def post(label, pattern, replacement=b"missing"):
        check(
            label,
            1,
            first + b"HANDOFF B A-disconnected" + re.sub(pattern, replacement, after, count=1),
        )

    post(
        "private wake lost",
        f"TRACE t={worker} a={abi.futex} b={info['private_futex']} c=0x81 d=0x1".encode(),
    )
    post(
        "shared duplicate wake",
        f"TRACE t=1 a={abi.futex} b=0x3000004 c=0x1 d=0x0".encode(),
        f"TRACE t=1 a={abi.futex} b=0x3000004 c=0x1 d=0x1".encode(),
    )
    post("missing original socket", b"KEEP HTTP reused 206")
    post("missing second accept response", b"KEEP HTTP fresh 206")
    post(
        "short aio",
        f"(TRACE t={thread} a={source} b=0x[0-9a-f]+ c=0x[0-9a-f]+ d=)0x8".encode(),
        rb"\g<1>0x7",
    )
    if record.get("blocked"):
        check("wrong retry PC", 0, a.replace(info["restart_pc"].encode(), b"0x1"))
        check("missing seal", 1, b.replace(b"KEEP B sealed", b"lost seal"))
        check("wrong futex", 1, b.replace(b"key=" + info["private_futex"].encode(), b"key=0x1"))
        check(
            "closed old FD",
            1,
            b.replace(
                b"KEEP wake shared",
                f"GLENDA:TRACE t=1 a={abi.close} b={info['retained_fd']:#x} c=0x0 d=0x0\nKEEP wake shared".encode(),
            ),
        )
        check(
            "descriptor replaced by dup2"
            if record["arch"] == "x86_64"
            else "descriptor replaced by dup3",
            1,
            b
            + f"GLENDA:TRACE t=1 a={abi.replace_fd} b=0x7 c={info['retained_fd']:#x} d={info['retained_fd']:#x}".encode(),
        )
        post("rename failed", f"(TRACE t=1 a={abi.renameat} .*? d=)0x0".encode(), rb"\g<1>0xffff")
        post(
            "same inode",
            rb"KEEP B renamed old=([0-9]+) new=[0-9]+",
            rb"KEEP B renamed old=\1 new=\1",
        )
        post(
            "wrong first open",
            f"(TRACE t=1 a={abi.openat} .*? c=)0x[0-9a-f]+".encode(),
            rb"\g<1>0x1",
        )
        post("no private fault", b"KEEP B copied tid=2")
        post("old OFD not flushed", b"KEEP B synced old=")
    if record.get("wait_owner"):
        post("source still linked", b"A-link=none", b"A-link=present")
        post("cold file digest", rb"sha256=[0-9a-f]{64}", b"sha256=0")
        post(
            "early close cold FD",
            b"COLD B trap",
            f"TRACE t=1 a={abi.close} b=0x5 c=0x0 d=0x0\nCOLD B trap".encode(),
        )
        check("late empty wake", 0, a + b"GLENDA:WAIT empty owner=1 key=0 op=1 count=0\n")
        if b"WAIT empty" in a:
            check("unconfirmed early wake", 0, a.replace(b"WAIT empty", b"missing", 1))
            check("invented early wake winner", 0, a.replace(b"op=1 count=0", b"op=1 count=1", 1))
        check("missing source admission", 0, a.replace(b"WAIT admitted key=3", b"missing"))
        check("missing source fence", 0, a.replace(b"old-expiry=denied", b"old-expiry=accepted", 1))
        check(
            "deadline restart",
            1,
            re.sub(rb"(WAIT active key=2 .*? remaining=)\d+", rb"\g<1>120000000000", b),
        )
        check("missing replay", 1, b.replace(b"replay=match", b"replay=missing", 1))
        check("stale wait", 1, b.replace(b"owner=2 version=2", b"owner=2 version=1", 1))
        post("winner rewritten", b"count=0 state=5", b"count=1 state=3")
        post("duplicate delivery", rb"(GLENDA:WAIT delivered .*?\r?\n)", rb"\1\1")
    if "http_wire" in record:
        check("missing peek", 1, b.replace(b"WIRE peek tcp=", b"missing"))
        check("missing dup", 1, b.replace(f"TRACE t=1 a={abi.dup} ".encode(), b"lost dup "))
        post(
            "alias offset", f"TRACE t=1 a={abi.seek} b={info['alias_fd']:#x} c=0x0 d=0x18".encode()
        )
        post("no half-close", b"eof=1", b"eof=0")
        post("wrong old Op", rb"(WIRE check epoch=\d+ op=)\d+", rb"\g<1>1")
        post("missing old wait", b"WIRE wait op=")
        post("different original bytes", rb"response=[0-9a-f]{64}", b"response=0")
        bad = [dict(e) for e in record["http_wire"]]
        bad[1]["nonce"] = bad[0]["nonce"]
        try:
            verify_serial(logs, dict(record, http_wire=bad))
        except ValueError:
            rejected.append("replayed client nonce")
        else:
            raise AssertionError("duplicate client nonce accepted")
    if record.get("direct_sockets"):
        check(
            "wrong guest ISA",
            2,
            c.replace(f"NATIVE machine={abi.machine} ".encode(), b"NATIVE machine=0 ", 1),
        )
        check(
            "PID1 loopback", 1, b + f"GLENDA:TRACE t=1 a={abi.connect} b=0x3 c=0x1 d=0x0\n".encode()
        )
        check("wrong client peer", 1, b.replace(b"PROXY offer tcp=", b"PROXY offer missing=", 1))
        check(
            "wrong listener",
            1,
            b.replace(f"TRACE t={info['master']} a={abi.bind} ".encode(), b"missing "),
        )
        post(
            "old stream not closed",
            f"TRACE t={worker} a={abi.close} b={info['sockets'][0]:#x} c=0x0 d=0x0".encode(),
        )
        post("lost NODELAY", b"nodelay=1", b"nodelay=0")
        post(
            "recycled stream handle",
            rb"(PROXY state=70 .*? handle=)\d+",
            rb"\g<1>" + str(report["proxy"]["handles"][2]).encode(),
        )
    return dict(profile=report["profile"], operation=info["operation"], rejected=rejected)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("reports", type=Path, nargs="+")
    print(json.dumps([negative(path) for path in parser.parse_args().reports], indent=2))
