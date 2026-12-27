"""Offline control-proof validation. These inputs are not boot records."""
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check


class Control(unittest.TestCase):
    def test_mutations(self):
        trace = (b"GLENDA:KHI KHB1 bytes=416 offered=223 copy=1 sha256=" + b"a" * 64 +
                 b"\r\nGLENDA:KHI control accepted=223 absolute=65537 avail=1 used=1\r\n")
        self.assertEqual(check.control_sample(trace, True, True, True)["seq"], 65537)
        for wrong in (trace * 2, trace.replace(b"used=1", b"used=0"),
                      trace.replace(b"copy=1", b"copy=0"), trace.replace(b"65537", b"1"),
                      trace.replace(b"offered=223", b"offered=15"),
                      trace.replace(b"accepted=223", b"accepted=31")):
            with self.assertRaises(RuntimeError):
                check.control_sample(wrong, True, True, True)
