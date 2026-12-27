"""Offline control-proof validation. These inputs are not boot records."""
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check


class Control(unittest.TestCase):
    def test_preflight(self):
        probe = b"XNU Mach: KHB1 preflight truncated=416 invalid=11 unchanged=1\r\n"
        accept = b"XNU Mach: KHB1 Accept console online\n"
        check.preflight_sample(probe + accept, True, check.MACH)
        check.preflight_sample(accept, False, check.MACH)
        for bad in (accept, probe, accept + probe, probe * 2 + accept,
                    probe.replace(b"416", b"415") + accept,
                    probe.replace(b"=1\r", b"=10\r") + accept):
            with self.subTest(bad=bad), self.assertRaises(RuntimeError):
                check.preflight_sample(bad, True, check.MACH)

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

    def test_response_stream(self):
        line = b"KHI responses=0000000000010103 fnv64=0123456789abcdef\r\n"
        control = {"seq": 65795}
        check.response_sample(line, True, control)
        self.assertEqual(control["responses_fnv64"], "0123456789abcdef")
        for bad in (b"", line + line, line.replace(b"10103", b"10102"),
                    line.replace(b"abcdef", b"abcdeg"), line.replace(b"abcdef", b"abcdef0")):
            with self.subTest(bad=bad), self.assertRaises(RuntimeError):
                check.response_sample(bad, True, {"seq": 65795})
        with self.assertRaises(RuntimeError):
            check.response_sample(line, False, {"seq": 65795})
