"""Real controlling PTY with a synthetic launcher. Never starts QEMU."""
from pathlib import Path
import sys
import unittest

from serial_pty import drive


LAUNCHER = r"""
import os, sys, termios, time, tty
mode = sys.argv[1]
assert os.isatty(0) and os.isatty(1) and os.isatty(2) and os.tcgetpgrp(0) == os.getpgrp()
original = termios.tcgetattr(0)
tty.setraw(0)
trace = b"GLENDA:TRACE t=1 a=2 b=0x3 c=0x4 d=0x5\r\n"

def emit(line):
    os.write(1, line[:2]+trace[:10])
    time.sleep(.003)
    os.write(1, trace[10:]+line[2:])

if mode == "timeout":
    time.sleep(10)
os.write(1, b"build x86_64 3.25.1\r\nGLENDA:ENTRY\r\n")
for cmd, response in [(b"uname -m", b"x86_64"), (b"cat /etc/alpine-release", b"3.25.1"), (b"exit 0", None)]:
    emit(b"/ # ")
    line = b""
    while not line.endswith(b"\r"):
        line += os.read(0, 1)
    assert line == cmd + b"\r"
    emit(cmd+b"\r\n")
    if response:
        emit((b"private-placeholder" if mode == "bad" else response)+b"\r\n")
emit(b"GLENDA:FLUSH status=0\r\n")
if mode != "missing":
    emit(b"GLENDA:ENVIRONMENT_REAPED\r\n")
if mode != "unrestored":
    termios.tcsetattr(0, termios.TCSANOW, original)
sys.exit(1 if mode == "nonzero" else 0)
"""


class TerminalTests(unittest.TestCase):
    def invoke(self, mode, timeout=5):
        drive([sys.executable, "-B", "-c", LAUNCHER, mode], Path.cwd(), "x86_64", timeout)

    def test_fragmented_trace(self):
        self.invoke("ok")

    def test_reject_bad_session(self):
        for mode, message in (("bad", "result for uname"), ("missing", "unclean serial shutdown"),
                              ("unrestored", "not restored"), ("nonzero", "launcher exit 1")):
            with self.subTest(mode=mode), self.assertRaisesRegex(RuntimeError, message) as failure:
                self.invoke(mode)
            self.assertNotIn("private-placeholder", str(failure.exception))

    def test_timeout(self):
        with self.assertRaisesRegex(TimeoutError, "shell prompt"):
            self.invoke("timeout", 0.2)


if __name__ == "__main__":
    unittest.main()
