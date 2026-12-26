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


INIT = r"""
import os, secrets, sys, tempfile, termios, tty
from pathlib import Path

def emit(data):
    os.write(1, data.replace(b"\n", b"\r\r\n"))

def read():
    line = b""
    while not line.endswith((b"\n", b"\r")):
        line += os.read(0, 1)
    return line.rstrip()

original = termios.tcgetattr(0)
tty.setraw(0)
with tempfile.TemporaryDirectory() as folder:
    path = Path(folder)/"login.password"
    password = secrets.token_hex(16).encode()
    path.write_bytes(password + b"\n")
    path.chmod(0o600)
    emit(b"Serial login: root\nSession password file: " + os.fsencode(path) + b"\n")
    emit(b"GLENDA:ENTRY\nGLENDA:ENTRY_BIND\nGLENDA:IMAGE slot=1 pid=1 kind=0 path=/sbin/init detail=\n")
    for level in (b"sysinit", b"boot", b"default"):
        emit(b"GLENDA:IMAGE slot=2 pid=2 kind=1 path=/sbin/openrc detail=" + level + b"\n")
    emit(b"GLENDA:IMAGE slot=2 pid=399 kind=0 path=/sbin/getty detail=\nlocalhost login: ")
    assert read() == b"root"
    emit(b"GLENDA:IMAGE slot=2 pid=399 kind=0 path=/bin/login detail=\nPassword: ")
    if sys.argv[1] != "unsafe":
        emit(b"GLENDA:TRACE t=2 a=1014 b=0x0 c=0x18f d=0x0\n")
    emit(b"GLENDA:TRACE t=2 a=16 b=0x0 c=0x5402 d=0x0\n")
    emit(b"GLENDA:TRACE t=2 a=1013 b=0x0 c=0x18f d=0x0\n")
    assert read() == password
    if sys.argv[1] == "echo":
        emit(password)
    for cmd, result in [(b"uname -m", b"x86_64"), (b"cat /etc/alpine-release", b"3.25.1"),
                        (b"id -u", b"0"), (b"poweroff", b"")]:
        emit(b"localhost:~# ")
        assert read() == cmd
        emit(cmd + b"\n" + result + b"\n")
    emit(b"GLENDA:IMAGE slot=2 pid=999 kind=1 path=/sbin/openrc detail=shutdown\n")
    emit(b"GLENDA:FLUSH status=0\nGLENDA:ENVIRONMENT_REAPED\n")
    termios.tcsetattr(0, termios.TCSANOW, original)
"""


class TerminalTests(unittest.TestCase):
    def test_login(self):
        def invoke(mode):
            drive([sys.executable, "-B", "-c", INIT, mode], Path.cwd(), "x86_64", 5, shell=False)

        invoke("ok")
        with self.assertRaisesRegex(RuntimeError, "no-echo"):
            invoke("unsafe")
        with self.assertRaisesRegex(RuntimeError, "password echoed"):
            invoke("echo")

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
