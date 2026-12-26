#!/usr/bin/env python3
"""Check the interactive Alpine serial launcher on a real controlling PTY.

Run from the checkout with x86_64 --bundle DIR or aarch64 --xtask, for example.
Never persist the transcript or include terminal contents in failures.
"""
import argparse
import fcntl
import json
import math
import os
from pathlib import Path
import pty
import re
import select
import signal
import subprocess as sp
import sys
import termios
import time

sys.dont_write_bytecode = True
from console import PLATFORMS, ROOT, clean, login_reader, require

RELEASE = "3.25.1"
PROMPT = b"/ # "
STEPS = (b"uname -m", b"cat /etc/alpine-release", b"exit 0")


def controlling_terminal():
    os.setsid()
    fcntl.ioctl(0, termios.TIOCSCTTY, 0)


def stop(proc):
    if proc.poll() is None:
        # Only terminate the session created for this test.
        os.killpg(proc.pid, signal.SIGTERM)
        try:
            proc.wait(timeout=5)
        except sp.TimeoutExpired:
            os.killpg(proc.pid, signal.SIGKILL)
            proc.wait()


def login(proc, master, slave, arch, deadline):
    # Read only the host launcher's private session file. Never parse guest
    # output for a path once the kernel has started.
    data = bytearray()
    stage = "login prompt"
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError("serial timeout during " + stage)
        if not select.select([master], [], [], min(.2, remaining))[0]:
            require(proc.poll() is None, "launcher stopped during " + stage)
            continue
        block = os.read(master, 65536)
        require(block, "unexpected PTY EOF")
        data.extend(block.replace(b"\r", b""))
        require(len(data) < 128 << 20, "excessive login output")
        if stage == "login prompt" and b"login:" not in data[-2048:]:
            continue
        tail = clean(data[-2048:])
        if stage == "login prompt" and b" login:" in tail and b"path=/sbin/getty " in data:
            header, entry, _ = data.partition(b"GLENDA:ENTRY")
            paths = re.findall(rb"(?m)^Session password file: ([^\r\n]+)", header)
            require(entry and len(paths) == 1 and b"Serial login: root" in header,
                    "missing launcher login instructions")
            path = Path(os.fsdecode(paths[0]))
            require(path.is_absolute() and path.name == "login.password"
                    and path.parent.lstat().st_mode == 0o40700 and path.lstat().st_mode == 0o100600
                    and path.lstat().st_uid == path.parent.lstat().st_uid == os.getuid(),
                    "unsafe session file")
            stages = re.findall(rb"kind=1 path=/sbin/openrc detail=(sysinit|boot|default)\r?\n", data)
            require(len(re.findall(rb"GLENDA:ENTRY\r?\n", data)) == 1 and b"pid=1 kind=0 path=/sbin/init " in data
                    and stages == [b"sysinit", b"boot", b"default"], "missing init or OpenRC runlevels")
            require(not termios.tcgetattr(slave)[3] & (termios.ECHO | termios.ICANON), "PTY still in cooked mode")
            data.clear()
            require(os.write(master, b"root\n") == 5, "short login write")
            stage = "password prompt"
        elif stage == "password prompt" and b"Password:" in data and login_reader(data, arch):
            password = path.read_bytes().rstrip(b"\n")
            require(re.fullmatch(rb"[a-f0-9]{32}", password), "invalid session password file")
            require(os.write(master, password + b"\n") == len(password)+1, "short password write")
            stage = "authenticated shell"
        elif stage == "authenticated shell" and b"~# " in tail:
            require(password not in data and password not in clean(data), "password echoed by login")
            return path


def drive(args, directory, arch, timeout, shell=True):
    master, slave = pty.openpty()
    try:
        termios.tcsetwinsize(slave, (24, 80))
        original = termios.tcgetattr(slave)
        deadline = time.monotonic() + timeout
        with sp.Popen(args, cwd=directory, stdin=slave, stdout=slave, stderr=slave,
                      env=dict(os.environ, TERM="xterm", GLENDA_SERIAL_TEST_TRACE="1"), preexec_fn=controlling_terminal) as proc:
            try:
                password_file = None if shell else login(proc, master, slave, arch, deadline)
                session(proc, master, slave, arch, deadline, shell)
                if password_file:
                    require(not os.path.lexists(password_file), "session file survived shutdown")
            finally:
                stop(proc)
            require(proc.returncode == 0, f"launcher exit {proc.returncode}")
            require(termios.tcgetattr(slave) == original, "host PTY settings were not restored")
    finally:
        os.close(slave)
        os.close(master)


def session(proc, master, slave, arch, deadline, shell):
    prompt = PROMPT if shell else b"~# "
    steps = STEPS if shell else (*STEPS[:2], b"id -u", b"poweroff")
    phase = 0
    names = ("shell prompt", "uname", "Alpine release", "shutdown")
    expected = (arch.encode(), RELEASE.encode(), b"0")
    if not shell:
        names = (*names[:3], "root uid", "shutdown")
        phase = 1
        require(os.write(master, steps[0] + b"\r") == len(steps[0])+1, "short PTY write")
    pending = b""
    output = bytearray()
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError("serial timeout during " + names[phase])
        if not select.select([master], [], [], min(0.2, remaining))[0]:
            if proc.poll() is not None:
                break
            continue
        block = os.read(master, 65536)
        require(block, "unexpected PTY EOF")
        # Traces can split any two characters of a prompt or output line.
        # Keep an incomplete record until its terminating newline arrives.
        pending += block.replace(b"\r", b"")
        cut = pending.rfind(b"\n") + 1
        output.extend(clean(pending[:cut]))
        pending = pending[cut:]
        require(len(output) + len(pending) < 8 << 20, "excessive serial output")
        if phase == len(steps) or not (output[-len(prompt):] + clean(pending)).endswith(prompt):
            continue
        body = (output + clean(pending))[:-len(prompt)]
        lines = body.splitlines()
        require(not re.search(rb"GLENDA:(FAIL|DENIED|STOP_FAILED|BLOCK_ERROR)", body), "guest error")
        if phase == 0:
            require(lines.count(b"GLENDA:ENTRY") == 1, "missing kernel entry")
        else:
            require(lines.count(steps[phase-1]) == 1 and lines.count(expected[phase-1]) == 1
                    and lines.index(steps[phase-1]) < lines.index(expected[phase-1]),
                    "missing command echo or result for " + names[phase])
        require(not termios.tcgetattr(slave)[3] & (termios.ECHO | termios.ICANON), "PTY still in cooked mode")
        command = steps[phase] + b"\r"
        require(os.write(master, command) == len(command), "short PTY write")
        phase += 1
        output.clear()
        pending = b""
    require(phase == len(steps), f"launcher exited during {names[phase]} with status {proc.returncode}")
    output.extend(clean(pending))
    lines = output.splitlines()
    if not shell:
        require(b"kind=1 path=/sbin/openrc detail=shutdown" in output, "missing OpenRC shutdown")
    require(lines.count(steps[-1]) == 1 and b"GLENDA:FLUSH status=0" in lines
            and lines.count(b"GLENDA:ENVIRONMENT_REAPED") == 1
            and lines.index(steps[-1]) < lines.index(b"GLENDA:FLUSH status=0") < lines.index(b"GLENDA:ENVIRONMENT_REAPED")
            and not re.search(rb"GLENDA:(FAIL|DENIED|STOP_FAILED|BLOCK_ERROR|FLUSH status=(?!0\n))", output),
            "unclean serial shutdown")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=PLATFORMS)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--bundle", type=Path, help="extracted Glenda bundle containing run.py")
    mode.add_argument("--xtask", action="store_true", help="build and run the offline checkout")
    parser.add_argument("--shell", action="store_true", help="test the diagnostic shell")
    parser.add_argument("--timeout", type=float, default=600, help="total seconds including build")
    opts = parser.parse_args()
    if not math.isfinite(opts.timeout) or opts.timeout <= 0:
        parser.error("timeout must be positive and finite")
    if opts.bundle:
        args = [sys.executable, "-B", "run.py", opts.arch]
        directory = opts.bundle.resolve(strict=True)
    else:
        args = ["cargo", "xtask", "--offline", "--config", opts.arch + "-linux", "run", "--disk", "target/alpine"]
        directory = ROOT
    if opts.shell:
        args.append("--shell")
    drive(args, directory, opts.arch, opts.timeout, opts.shell)
    print(json.dumps(dict(arch=opts.arch, launcher="bundle" if opts.bundle else "xtask",
                          alpine=RELEASE, boot="shell" if opts.shell else "init",
                          terminal_restored=True, environment_reaped=True, status="pass")))


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, sp.SubprocessError, termios.error) as error:
        sys.exit(f"Serial PTY failed: {error}")
