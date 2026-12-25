"""Local test of the SSH subprocess wrapper and its serial-drain loop."""
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True

from openssh import security_events, check_events
import ssh


class EvidenceTests(unittest.TestCase):
    def test_security_events(self):
        for arch, root, prctl in (("aarch64", 51, 167), ("riscv64", 51, 167), ("x86_64", 161, 157)):
            raw = (f"GLENDA:TRACE t=4 a={root} b=0x10 c=0x0 d=0x0\n"
                   f"GLENDA:TRACE t=4 a={prctl} b=0x26 c=0x1 d=0x0\n"
                   f"GLENDA:TRACE t=4 a={prctl} b=0x16 c=0x2 d=0x0\n").encode()
            rows = security_events(arch, raw)
            check_events(rows, False)
            with self.assertRaises(RuntimeError):
                check_events(rows, True)
            for bad in (raw.replace(b"0x16", b"0x17"), raw.replace(b"0x2 ", b"0x1 "),
                        raw.replace(b"t=4", b"t=5", 1), raw.replace(b"d=0x0", b"d=0xffffffffffffffff", 1)):
                with self.assertRaises(RuntimeError):
                    check_events(security_events(arch, bad), False)


class ClientTests(unittest.TestCase):
    def receive(self, wait):
        self.seen = self.path.read_bytes()
        return True

    def test_private_forward(self):
        cmd = ["qemu", "-netdev", "user,id=net0"]
        with ssh.Forward() as f:
            self.assertTrue(f.key.is_file())
            self.assertFalse(f.key.stat().st_mode & 0o077)
            self.assertGreater(f.port, 0)
            forwarded = f.forward(cmd)
            self.assertEqual(forwarded[-1], f"user,id=net0,hostfwd=tcp:127.0.0.1:{f.port}-:2222")
            self.assertEqual(cmd[-1], "user,id=net0")
            with self.assertRaises(RuntimeError):
                f.forward(forwarded)
            with self.assertRaises(RuntimeError):
                f.forward(cmd * 2)
            client = f.client(self, f.key.with_suffix(".pub").read_text())
            self.assertIn("StrictHostKeyChecking=yes", client.args)
            self.assertIn("PreferredAuthentications=publickey", client.args)
            self.assertIn("IdentityAgent=none", client.args)
            hosts = (f.directory / "known_hosts").read_text()
            self.assertTrue(hosts.startswith(f"[127.0.0.1]:{f.port} ssh-ed25519 "))
            with self.assertRaises(RuntimeError):
                f.client(self, "")
        self.assertFalse(f.directory.exists())

    def test_stream(self):
        script = "printf one; printf two >&2; sleep .35; cat; exit 37"
        with tempfile.TemporaryDirectory() as work:
            self.path = Path(work) / "binary"
            self.seen = None
            with self.path.open("wb") as log:
                result = ssh.Client(self, ["sh", "-c"]).run(script, data=b"a\0b", log=log)
            self.assertEqual(self.seen, b"onetwo")
            self.assertEqual(self.path.read_bytes(), b"onetwoa\0b")
            self.assertEqual(result.returncode, 37)
            self.assertIsNone(result.stdout)
            self.assertIsNone(result.stderr)

    def test_pipes(self):
        result = ssh.Client(self, ["sh", "-c"]).run("cat; printf two >&2; exit 23", data=b"one")
        self.assertIsInstance(result, subprocess.CompletedProcess)
        self.assertEqual((result.returncode, result.stdout, result.stderr), (23, b"one", b"two"))


if __name__ == "__main__":
    unittest.main()
