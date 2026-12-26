#!/usr/bin/env python3
"""Test io_uring through dynamic musl on Linux or a private Glenda volume."""
import argparse
import json
import os
from pathlib import Path
import platform
import re
import subprocess as sp
import sys
import tempfile

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "apps"))
from run import Guest, TARGET, TRACE, WORK, command, digest, prepare_layer, require
from console import PLATFORMS, check_fixture_fsck, clean, clean_interval, command_interval

MARKER = "io_uring NOP wrap file short EOF errors close passed"
WAIT = False
NOTIFY = False
NOTIFY_MARKER = "io_uring poll select epoll level edge wake close passed"
ARCHES = ("aarch64", "riscv64", "x86_64")
SUPPORTED = (*ARCHES, "loongarch64")


def build(arch, root):
    sysroot = TARGET / "alpine" / arch / "probe-sysroot"
    lib = sysroot / "usr/lib"
    out = root / "uring"
    source = "notify.c" if NOTIFY else "waits.c" if WAIT else "uring.c"
    sp.run(["clang", f"--target={arch}-linux-musl", f"--sysroot={sysroot}", "-fuse-ld=lld",
            "-idirafter", "/usr/include", "-idirafter", f"/usr/include/{platform.machine()}-linux-gnu",
            "-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-fPIE", "-pie",
            "-nostartfiles", "-nodefaultlibs", "-Wl,-z,now,-z,relro,-z,noexecstack",
            f"-Wl,--dynamic-linker=/lib/ld-musl-{arch}.so.1", lib / "Scrt1.o", lib / "crti.o",
            Path(__file__).with_name(source), lib / "libc.so", lib / "crtn.o", "-o", out], check=True)
    return out


def wait_evidence(arch, raw, slot, pid):
    events = []
    fd = None
    mappings = 0
    close, mmap, tgkill = (3, 9, 234) if arch == "x86_64" else (57, 222, 131)
    for row in TRACE.finditer(raw):
        task, nr = int(row[1]), int(row[2])
        a, b, result = (int(row[i], 16) for i in (3, 4, 5))
        if nr == 425:
            require(task == slot and a == 4 and b and 0 <= result < 2**31, "wait setup")
            fd = result
            events.append("setup")
        elif nr == 1013 and a == 426:
            require(task == slot and b == pid and result == 0, "unexpected blocked waiter")
            events.append("blocked")
        elif nr == 426:
            require(a == fd and b == result and b in (0, 1), "wait enter result")
            events.append(("submit" if b else "return") if task == slot else "worker")
            require(task == slot or b == 1, "worker must submit")
        elif nr == 427:
            raise RuntimeError("unexpected registration")
        elif nr == tgkill:
            require(task != slot and a == b == pid and result == 0, "wrong interruption target")
            events.append("send")
        elif nr == 1012 and (task == slot or a == 10):
            require(task == slot and a == 10 and b and result, "unexpected signal frame")
            events.append("handler")
        elif task == slot and nr == mmap and events == ["setup"] and 0 < result < 2**63:
            mappings += 1
        elif task == slot and nr == close and a == fd and result == 0:
            events.append("close")
    # Signal frames supply both interrupted results directly. The checked
    # binary verifies the saved register values, CQEs and file contents.
    require(mappings >= 2 and events == [
        "setup", "blocked", "worker", "return",
        "blocked", "send", "handler", "submit",
        "blocked", "send", "handler", "return", "close",
    ], f"wait trace mismatch: {events}")
    return dict(io_uring_setup=1, io_uring_enter=6, blocked=3, interrupted=2, submitted=3)


def notify_evidence(arch, raw, slot, pid):
    close, dup, mmap, unmap, poll, select, create, ctl, wait = (
        (3, 32, 9, 11, 271, 270, 291, 233, 281) if arch == "x86_64" else
        (57, 23, 222, 215, 73, 72, 20, 21, 22))
    # After the probe writes its final marker, ash may poll the console
    # again before the next command arrives. Keep that outside the probe.
    require(raw.count(NOTIFY_MARKER.encode()) == 1, "notification marker")
    raw, tail = raw.split(NOTIFY_MARKER.encode())
    for row in TRACE.finditer(tail):
        require(int(row[2]) not in (425, 426, 427) and
                not (int(row[1]) == slot and int(row[2]) in (close, dup, create, ctl, poll, select, wait, 1013)),
                "probe operation after completion")
    events = []
    mappings = []
    for row in TRACE.finditer(raw):
        task, nr = int(row[1]), int(row[2])
        a, b, rc = (int(row[i], 16) for i in (3, 4, 5))
        if nr == 425:
            require(task == slot and not events and a == 4 and b and rc < 1024, "notify setup")
            original = rc
            events.append("setup")
        elif nr in (426, 427):
            require(events and nr == 426, "unexpected ring call")
            events.append(("main" if task == slot else "worker", a, b, rc))
        elif nr == 1013 and a in (poll, select, wait, 426):
            require(task == slot and b == pid and rc == 0, "unexpected notification waiter")
            events.append(("sleep", a))
        elif not events:
            continue
        elif nr == mmap and len(events) == 1:
            require(task == slot and not a and 0 < rc < 2**63 and not rc % 4096, "ring mapping")
            mappings.append((rc, b))
        elif nr == unmap and task == slot and any(a == addr for addr, _ in mappings):
            events.append(("unmap", a, b, rc))
        elif nr == dup:
            require(task == slot and events == ["setup"] and a == original and rc < 1024 and rc != a,
                    "ring alias")
            alias = rc
            events.append("dup")
        elif nr == close and task == slot:
            events.append(("close", a, rc))
        elif nr == create:
            require(task == slot and events == ["setup", "dup", ("close", original, 0)]
                    and a == 0x80000 and rc < 1024 and rc != alias, "epoll creation")
            ep = rc
            events.append("epoll")
        elif nr in (ctl, poll, select, wait):
            require(task == slot, "wrong observer")
            if nr == poll:
                require(a and b == 1, "poll array")
            elif nr == select:
                require("dup" in events and a == alias + 1 and b, "select array")
            else:
                require("epoll" in events and a == ep and b, "wrong epoll")
            events.append((nr, b, rc) if nr == ctl else (nr, rc))

    require("epoll" in events and [size for _, size in mappings] == [208, 256]
            and mappings[0][0] != mappings[1][0], "missing notification setup")
    expected = ["setup", "dup", ("close", original, 0), "epoll", (ctl, 1, 0)]
    expected += [(poll, 1), (select, 1), (wait, 0), (poll, 0), (select, 0), (wait, 0)]
    expected += [("main", alias, 4, 4), (poll, 1), (select, 2), (wait, 1), (wait, 1),
                 (poll, 1), (select, 1), (wait, 0)]
    for nr in (poll, select, wait):
        expected += [("sleep", nr), ("worker", alias, 1, 1), (nr, 1)]
    expected += [(ctl, 3, 0), (wait, 0)]
    expected += [("main", alias, 1, 1), (wait, 1), (wait, 0)] * 2
    expected += [(wait, 0), ("unmap", *mappings[1], 0), (poll, 1), (wait, 1),
                 ("main", alias, 0, 2**64 - 14), ("unmap", *mappings[0], 0),
                 ("close", alias, 0), (poll, 1), (wait, 0), ("close", ep, 0)]
    require(events == expected, f"notification trace mismatch: {events}")
    return dict(io_uring_setup=1, io_uring_enter=7, submitted=9, blocked=3,
                ppoll=7, pselect6=5, epoll_pwait=14, epoll_ctl=2)


def evidence(arch, raw):
    images = list(re.finditer(rb"GLENDA:IMAGE slot=(\d+) pid=(\d+) kind=0 path=/uring detail=[^\n]*\n", raw))
    require(len(images) == 1, "missing or repeated uring image")
    slot = int(images[0][1])
    if NOTIFY:
        return notify_evidence(arch, raw[images[0].end():], slot, int(images[0][2]))
    if WAIT:
        return wait_evidence(arch, raw[images[0].end():], slot, int(images[0][2]))
    calls = []
    mappings = 0
    closed = set()
    for row in TRACE.finditer(raw, images[0].end()):
        nr = int(row[2])
        a, b, result = (int(row[i], 16) for i in (3, 4, 5))
        if result >= 2**63:
            result -= 2**64
        if nr in (425, 426, 427):
            require(int(row[1]) == slot, "wrong syscall slot")
            calls.append((nr, a, b, result))
        elif int(row[1]) == slot and len(calls) >= 4:
            if nr == (9 if arch == "x86_64" else 222) and result > 0:
                mappings += 1
            if nr == (3 if arch == "x86_64" else 57) and result == 0:
                closed.add(a)
    require(len(calls) >= 4 and [(n, a, r) for n, a, _, r in calls[:3]] ==
            [(425, 0, -22), (425, 4, -22), (425, 4, -14)], "setup negative cases")
    nr, entries, params, fd = calls[3]
    require(nr == 425 and entries == 4 and params and fd >= 0, "ring creation")
    expected = [(426, -1, 0, -9), (426, fd, 0, -22), (427, fd, 1, -38), (426, fd, 0, 0)]
    expected += [(426, fd, 4, 4), (426, fd, 0, 0)] * 5
    expected += [(426, fd, 1, 1)] * 4
    expected += [(426, fd, 2, 2), (426, fd, 1, 1)]
    expected += [(426, fd, 4, 4), (426, fd, 3, 3), (426, fd, 2, 1),
                 (426, fd, 1, -16), (426, fd, 1, 1), (426, fd, 0, -9)]
    alias = calls[-1][1]
    expected += [(426, alias, 1, 1), (426, alias, 0, -9)]
    require([(n, -1 if a & 0xffffffff == 0xffffffff else a, b, r) for n, a, b, r in calls[4:]] == expected,
            "submission, wait, registration or closed descriptor")
    require(mappings >= 2 and alias != fd and {fd, alias} <= closed, "missing ring mappings or close")
    return dict(io_uring_setup=4, io_uring_enter=len(expected)-1, io_uring_register=1,
                submitted=sum(row[3] for row in expected if row[3] > 0))


def replay(arch, root, image):
    boot = root / "boot"
    launch, result, inputs = (json.loads((boot / n).read_bytes())
                              for n in ("launch.json", "result.json", "input.json"))
    layer = json.loads((root / "root.ext4.json").read_bytes())
    raw = (boot / "serial.log").read_bytes()
    with tempfile.TemporaryDirectory() as tmp:
        binary = digest(build(arch, Path(tmp)))
    require(layer["arch"] == launch["arch"] == arch and launch["uefi"] == PLATFORMS[arch][1]
            and layer["source"] == digest(TARGET / "alpine" / arch / "system.ext4")
            and binary == digest(root / "uring") == layer["files"]["/uring"]["sha256"]
            and layer["initial_sha256"] == launch["layer"] and result["returncode"] == 0
            and launch["image"] == digest(image / "glenda.img")
            and launch["manifest"] == digest(image / "boot.index")
            and digest(root / "root.ext4") == result["layer"] and result["serial"] == digest(boot / "serial.log")
            and clean(raw) == (boot / "console.log").read_bytes(), "probe or boot identity")
    require(len(inputs) == 4 and inputs[-1]["data"] == "exit 0\n", "unexpected input")
    rows = [json.loads(row) for row in (boot / "commands.jsonl").read_bytes().splitlines()]
    require(len(rows) == 3, "unexpected command count")
    for i, cmd in enumerate(("uname -m", "/uring guest", "sync")):
        text, rc = command_interval(inputs, raw, cmd)
        require(inputs[i]["data"].startswith(cmd + ";") and rc[1] == "0", "failed command")
        require(rows[i] == dict(command=cmd, exit=0, output=text[:rc.start(1)]), "command record")
        if i < 2:
            require(text[:rc.start()].splitlines().count((arch, MARKER)[i]) == 1, "missing output")
    calls = evidence(arch, raw[inputs[1]["offset"]:inputs[2]["offset"]])
    for log in ("root.ext4.fsck.log", "fsck.log"):
        check_fixture_fsck((root / log).read_bytes(), arch)
    end = clean_interval(raw, inputs[-1]["offset"])
    require(end.startswith(b"exit 0\n") and end.endswith(b"GLENDA:ENVIRONMENT_REAPED\n")
            and raw.count(b"GLENDA:ENVIRONMENT_REAPED") == 1 and b"GLENDA:FLUSH status=0" in end
            and not any(b"GLENDA:" + k in raw for k in (b"FAIL", b"DENIED", b"BLOCK_ERROR", b"STOP_FAILED")),
            "shutdown")
    expected = dict(arch=arch, image=launch["image"], manifest=launch["manifest"],
                    base=layer["source"], binary=binary, calls=calls, fsck=0, status="pass")
    require(json.loads((root / "report.json").read_bytes()) == expected, "io_uring report mismatch")
    return expected | dict(serial=result["serial"], initial=launch["layer"], final=result["layer"])


def host():
    arch = platform.machine()
    require(arch in SUPPORTED, "unsupported Linux host")
    loader = TARGET / "alpine" / arch / "probe-sysroot/lib" / f"ld-musl-{arch}.so.1"
    with tempfile.TemporaryDirectory() as tmp:
        binary = build(arch, Path(tmp))
        out = sp.check_output([loader, binary, "host"], cwd=tmp, text=True, timeout=30)
        require(out.splitlines() == [MARKER], "host probe")
        print(json.dumps(dict(arch=arch, host="Linux", binary=digest(binary), status="pass")))


def check(arch, root, image):
    root.mkdir(parents=True, exist_ok=False)
    binary = build(arch, root)
    trace = root / "trace"
    trace.write_text("all\n")
    disk = root / "root.ext4"
    layer = prepare_layer(arch, disk, None, {"/uring": binary, "/etc/glenda.trace": trace})
    with Guest(arch, root / "boot", disk, image=image) as g:
        launch = json.loads((g.directory / "launch.json").read_text())
        require(launch["image"] == digest(image / "glenda.img")
                and launch["layer"] == layer["initial_sha256"], "boot identity")
        command(g, "uname -m", arch)
        start = len(g.serial)
        command(g, "/uring guest", MARKER)
        calls = evidence(arch, g.serial[start:])
        command(g, "sync")
        g.expect("/ # ")
        g.send("exit 0")
        g.finish(90)
    require(b"GLENDA:FLUSH status=0" in g.serial and b"GLENDA:FAIL" not in g.serial
            and b"GLENDA:DENIED" not in g.serial, "shutdown")
    with (root / "fsck.log").open("wb") as log:
        sp.run(["e2fsck", "-fn", disk], stdout=log, stderr=sp.STDOUT, check=True,
               env=dict(os.environ, LC_ALL="C"))
    report = dict(arch=arch, image=launch["image"], manifest=launch["manifest"],
                  base=layer["source"], binary=digest(binary), calls=calls, fsck=0, status="pass")
    (root / "report.json").write_text(json.dumps(report, indent=2) + "\n")


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("label", nargs="?")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--host", action="store_true", help="run comparable cases on native Linux")
    mode.add_argument("--image", type=Path, help="directory containing glenda.img and boot.index")
    parser.add_argument("--arch", nargs="+", choices=SUPPORTED)
    parser.add_argument("--work", type=Path, default=WORK)
    parser.add_argument("--replay", action="store_true")
    kind = parser.add_mutually_exclusive_group()
    kind.add_argument("--notify", action="store_true", help="run poll, select and epoll notifications")
    kind.add_argument("--wait", action="store_true", help="run pthread and signal waits")
    args = parser.parse_args()
    WAIT, NOTIFY = args.wait, args.notify
    if NOTIFY:
        MARKER = NOTIFY_MARKER
    if WAIT:
        MARKER = "io_uring pthread wake prefix once empty EINTR passed"
    if args.host:
        if args.label or args.arch or args.replay:
            parser.error("--host uses the native architecture and a temporary directory")
        host()
    else:
        if not args.label or not args.label.isalnum():
            parser.error("guest runs need an alphanumeric label")
        results = {}
        for arch in args.arch or ARCHES:
            folder = args.work.resolve() / args.label / arch
            if not args.replay:
                check(arch, folder, args.image.resolve())
            results[arch] = replay(arch, folder, args.image.resolve())
        print(json.dumps(results, indent=2))
