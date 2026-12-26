"""Host-only Debian validation logic."""
from pathlib import Path
import shlex
import tempfile
import subprocess as sp
import unittest
from unittest.mock import patch

import check


class DebianTests(unittest.TestCase):
    def test_noecho_and_blocked_read(self):
        login = b"GLENDA:IMAGE slot=7 pid=19 kind=0 path=/usr/bin/login detail=\n"
        disabled = b"GLENDA:TRACE t=7 a=1014 b=0x3 c=0x13 d=0x0\n"
        applied = b"GLENDA:TRACE t=7 a=16 b=0x3 c=0x5402 d=0x0\n"
        waiting = b"GLENDA:TRACE t=7 a=1013 b=0x0 c=0x13 d=0x0\n"
        raw = login + disabled + applied + b"Password: " + waiting
        self.assertTrue(check.protected_reader(raw, "x86_64"))
        for bad in (raw.replace(b"a=16 b=0x3", b"a=16 b=0x4"), raw.replace(login, b""),
                    raw.replace(disabled, b""), raw.replace(waiting, b""),
                    raw.replace(b"t=7 a=1013", b"t=8 a=1013"), raw + disabled):
            self.assertFalse(check.protected_reader(bad, "x86_64"))

    def test_termios2_read_order(self):
        login = b"GLENDA:IMAGE slot=7 pid=19 kind=0 path=/usr/bin/login detail=\n"
        echo = b"GLENDA:TRACE t=7 a=1014 b=0x3 c=0x13 d=0x0\n"
        apply = b"GLENDA:TRACE t=7 a=29 b=0x3 c=0x402c542b d=0x0\n"
        prompt = b"Password: "
        wait = b"GLENDA:TRACE t=7 a=1013 b=0x3f c=0x13 d=0x0\n"
        read = b"GLENDA:TRACE t=7 a=63 b=0x3 c=0x1 d=0x1\n"
        raw = login + echo + apply + prompt + wait
        for setter in (b"402c542b", b"402c542c", b"402c542d"):
            self.assertTrue(check.protected_reader(raw.replace(b"402c542b", setter), "loongarch64"))
        for bad in (raw.replace(echo, echo.replace(b"d=0x0", b"d=0x8")),
                    raw.replace(apply, apply.replace(b"d=0x0", b"d=0xfffffffffffffff2")),
                    raw.replace(apply, apply.replace(b"b=0x3", b"b=0x4")),
                    raw.replace(b"402c542b", b"802c542a"), raw.replace(wait, wait.replace(b"0x13", b"0x12")),
                    raw.replace(echo, echo + read), raw.replace(prompt + wait, wait + prompt),
                    raw + read, raw + echo, raw + apply, raw.replace(wait, b"")):
            with self.assertRaisesRegex(RuntimeError, "no protected Debian login read"):
                class Unprotected:
                    arch = "loongarch64"
                    serial = bad
                    sent = [{"offset": 0}]
                    def expect(self, *args):
                        pass
                    def send(self, line, secret=False):
                        if secret or line != "root":
                            raise AssertionError("unexpected credential send")
                    def receive(self, timeout):
                        return False
                check.login(Unprotected(), "unused")

    def test_echo_is_not_guest_output(self):
        self.assertEqual(check.result("input\nDT_BEGIN\nGLENDA:IMAGE pid=1\nactual\n", "actual"), "actual")
        for bad in ("actual\nDT_BEGIN\n", "actual\n", "DT_BEGIN\nactual", "x\nDT_BEGIN\nactual\nDT_BEGIN\n"):
            with self.assertRaises(RuntimeError):
                check.result(bad, "actual")

    def test_forky_only_for_loongarch(self):
        with tempfile.TemporaryDirectory() as td:
            disk = Path(td)/"system.ext4"
            disk.write_bytes(b"example")
            info = dict(stage="unpacked", distribution="Debian", arch="loongarch64", machine=258,
                        version="forky/sid", suite="forky", debian_arch="loong64",
                        initial_sha256=check.digest(disk), signers=["example"])
            with patch.object(check, "read", return_value=info):
                self.assertEqual(check.validate("loongarch64", disk, False), info)
            for key, value in (("suite", "trixie"), ("debian_arch", "arm64"), ("version", "13.8")):
                with patch.object(check, "read", return_value={**info, key: value}), self.assertRaises(RuntimeError):
                    check.validate("loongarch64", disk, False)
            for arch in check.ARCH:
                suite = "forky" if arch == "loongarch64" else "trixie"
                commands = {name: cmd for name, cmd, _, _ in check.online(arch)}
                self.assertIn("/dists/" + suite + "/InRelease", commands["inrelease"])
                self.assertIn("Codename: " + suite, commands["codename"])

    def test_manifest_binding(self):
        with tempfile.TemporaryDirectory() as td:
            disk = Path(td)/"system.ext4"
            disk.write_bytes(b"example")
            info = dict(stage="unpacked", distribution="Debian", arch="x86_64", machine=62, version="13.8",
                        initial_sha256=check.digest(disk), signers=["example"])
            with patch.object(check, "read", return_value=info):
                self.assertEqual(check.validate("x86_64", disk, False), info)
                with self.assertRaises(RuntimeError):
                    check.validate("aarch64", disk, False)
                with self.assertRaises(RuntimeError):
                    check.validate("x86_64", disk, True)
                disk.write_bytes(b"changed")
                with self.assertRaises(RuntimeError):
                    check.validate("x86_64", disk, False)

    def test_configured_packages(self):
        info = dict(arch="aarch64", packages={"apt": "3.0.4"})
        status = b"Package: apt\nStatus: install ok installed\nArchitecture: arm64\nVersion: 3.0.4\n"
        check.verify_packages(status, info)
        check.verify_packages(status.replace(b"arm64", b"all"), info)
        for bad in (status.replace(b"installed", b"unpacked"), status.replace(b"arm64", b"amd64"),
                    status.replace(b"3.0.4", b"3.0.5"), status + b"\n" + status, b""):
            with self.assertRaises(RuntimeError):
                check.verify_packages(bad, info)

    def test_fifo_reference(self):
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder)/"pipe"
            command = check.python_command(check.FIFO) + " " + shlex.quote(str(path))
            self.assertLess(len(command), 3000)
            self.assertEqual(sp.check_output(["/bin/sh", "-c", command]), b"fifo ok\n")
            self.assertFalse(path.exists())

    def test_boot_selection_and_memory(self):
        self.assertEqual(check.cmdline("A", False), "glenda.log=audit init=/bin/sh")
        self.assertEqual(check.cmdline("B", False), "glenda.log=audit trace=syscalls")
        self.assertEqual(check.cmdline("B", True), "")
        self.assertEqual(check.memory_mib(256 << 20), 2048)
        self.assertEqual(check.memory_mib(512 << 20), 3072)
        self.assertEqual(check.memory_mib(1 << 30), 4096)
        self.assertEqual(check.memory_mib(2 << 30), 8192)
        self.assertEqual(check.memory_mib(4 << 30), 10240)
        for size in (513 << 20, (512 << 20)+1, 0):
            with self.assertRaises(RuntimeError):
                check.memory_mib(size)

    def test_startup_diagnostics(self):
        self.assertEqual(check.boot_issues(b"ERROR: could not open /proc/stat\nmount: /run/lock: failed"),
                         ["proc-stat", "run-lock"])
        self.assertEqual(check.boot_issues(b"normal startup"), [])

    def test_live_is_explicit(self):
        info = dict(arch="x86_64", version="13.8", fixture=dict(sha256="a"*64, version="2.10-1"))
        for live in (True, False):
            commands = {n: c for n,c,_,_ in check.suite("A", info, "fixture", 12345, True, False, live)}
            self.assertEqual("signature" in commands, live)
            self.assertEqual("inrelease" in commands, live)
            if live:
                self.assertIn("https://deb.debian.org/debian/dists/trixie/InRelease", commands["inrelease"])
                self.assertIn("sqv --keyring=", commands["signature"])
                self.assertNotIn("--insecure", commands["inrelease"])

    def test_distinct_scope(self):
        info = dict(arch="x86_64", version="13.8", fixture=dict(sha256="a"*64, version="2.10-1"))
        for full, legacy in ((True, False), (True, True), (False, False)):
            cases = list(check.suite("A", info, "fixture", 12345, full, legacy))
            names = [name for name, *_ in cases]
            self.assertEqual(len(set(names)), len(cases))
            self.assertEqual("install" in names, full)
            self.assertEqual("selector" in names, legacy and full)
            self.assertEqual(names[-1], "sync")


if __name__ == "__main__":
    unittest.main()
