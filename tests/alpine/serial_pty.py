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
from console import PLATFORMS, ROOT, clean, require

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


def drive(args, directory, arch, timeout):
    master, slave = pty.openpty()
    try:
        termios.tcsetwinsize(slave, (24, 80))
        original = termios.tcgetattr(slave)
        deadline = time.monotonic() + timeout
        with sp.Popen(args, cwd=directory, stdin=slave, stdout=slave, stderr=slave,
                      env=dict(os.environ, TERM="xterm"), preexec_fn=controlling_terminal) as proc:
            try:
                session(proc, master, slave, arch, deadline)
            finally:
                stop(proc)
            require(proc.returncode == 0, f"launcher exit {proc.returncode}")
            require(termios.tcgetattr(slave) == original, "host PTY settings were not restored")
    finally:
        os.close(slave)
        os.close(master)


def session(proc, master, slave, arch, deadline):
    phase = 0
    names = ("shell prompt", "uname", "Alpine release", "shutdown")
    expected = (arch.encode(), RELEASE.encode())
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
        if phase == len(STEPS) or not (output[-len(PROMPT):] + clean(pending)).endswith(PROMPT):
            continue
        body = (output + clean(pending))[:-len(PROMPT)]
        lines = body.splitlines()
        require(not re.search(rb"GLENDA:(FAIL|DENIED|STOP_FAILED|BLOCK_ERROR)", body), "guest error")
        if phase == 0:
            require(lines.count(b"GLENDA:ENTRY") == 1, "missing kernel entry")
        else:
            require(lines.count(STEPS[phase-1]) == 1 and lines.count(expected[phase-1]) == 1
                    and lines.index(STEPS[phase-1]) < lines.index(expected[phase-1]),
                    "missing command echo or result for " + names[phase])
        require(not termios.tcgetattr(slave)[3] & (termios.ECHO | termios.ICANON), "PTY still in cooked mode")
        command = STEPS[phase] + b"\r"
        require(os.write(master, command) == len(command), "short PTY write")
        phase += 1
        output.clear()
        pending = b""
    require(phase == len(STEPS), f"launcher exited during {names[phase]} with status {proc.returncode}")
    output.extend(clean(pending))
    lines = output.splitlines()
    require(lines.count(STEPS[-1]) == 1 and b"GLENDA:FLUSH status=0" in lines
            and lines.count(b"GLENDA:ENVIRONMENT_REAPED") == 1
            and lines.index(STEPS[-1]) < lines.index(b"GLENDA:FLUSH status=0") < lines.index(b"GLENDA:ENVIRONMENT_REAPED")
            and not re.search(rb"GLENDA:(FAIL|DENIED|STOP_FAILED|BLOCK_ERROR|FLUSH status=(?!0\n))", output),
            "unclean serial shutdown")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=PLATFORMS)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--bundle", type=Path, help="extracted Glenda bundle containing run.py")
    mode.add_argument("--xtask", action="store_true", help="build and run the offline checkout")
    parser.add_argument("--timeout", type=float, default=600, help="total seconds including build")
    opts = parser.parse_args()
    if not math.isfinite(opts.timeout) or opts.timeout <= 0:
        parser.error("timeout must be positive and finite")
    if opts.bundle:
        args = [sys.executable, "-B", "run.py", opts.arch]
        directory = opts.bundle.resolve(strict=True)
    else:
        args = ["cargo", "xtask", "--offline", "--config", opts.arch + "-alpine", "run", "--alpine"]
        directory = ROOT
    drive(args, directory, opts.arch, opts.timeout)
    print(json.dumps(dict(arch=opts.arch, launcher="bundle" if opts.bundle else "xtask",
                          alpine=RELEASE, terminal_restored=True, environment_reaped=True, status="pass")))


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, sp.SubprocessError, termios.error) as error:
        sys.exit(f"Serial PTY failed: {error}")
