"""Offline evidence checks, independent of full-system test results."""
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check
from linked_xnu import linked_xnu


class Resident(unittest.TestCase):
    def test_guard(self):
        trace = b"GLENDA:KHI guard bytes=256 irq=25 warmup=1\r\n"
        self.assertEqual(check.guard_sample(trace, True, 26)["checked"], 25)
        self.assertIsNone(check.guard_sample(b"", True, None))
        self.assertIsNone(check.guard_sample(b"", False, 26))
        for bad in (b"", trace * 2, trace.replace(b"256", b"128"),
                    trace.replace(b"irq=25", b"irq=24"), trace.replace(b"warmup=1", b"warmup=2")):
            with self.subTest(bad=bad), self.assertRaises(RuntimeError):
                check.guard_sample(bad, True, 26)

    def test_returns(self):
        depth = b"XNU Mach: resident guard=256 tls=1 write_depth=01200\n"
        host = b"GLENDA:KHI resident returns=33 tls=1 stack=1\r\n"
        self.assertEqual(check.resident_sample(depth, True, None)["write_depth"], 1200)
        self.assertEqual(check.resident_sample(host, False, 33)["checked_returns"], 33)
        check.resident_sample(depth + host, True, 33)
        for bad in (depth, host, depth * 2 + host, depth + host * 2,
                    depth + host.replace(b"33", b"32"), depth.replace(b"256", b"255") + host,
                    depth.replace(b"01200", b"65536") + host, depth + host.replace(b"tls=1", b"tls=0")):
            with self.subTest(bad=bad), self.assertRaises(RuntimeError):
                check.resident_sample(bad, True, 33)

    def test_foreign_object(self):
        with tempfile.TemporaryDirectory() as tmp:
            obj = Path(tmp) / "sample.o"
            subprocess.run(["clang", "--target=aarch64-none-elf", "-x", "assembler",
                            "-c", "-", "-o", obj], input=b".text\nret\n", check=True)
            with self.assertRaisesRegex(ValueError, "missing"):
                linked_xnu(obj.read_bytes(), bytes.fromhex("c0035fd6"), 0, 4)
            with self.assertRaisesRegex(ValueError, "differs"):
                linked_xnu(obj.read_bytes(), b"\0" * 4, 0, 4)
