"""Offline checker negative cases. Not boot results."""
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check


class TaskSample(unittest.TestCase):
    def test_interval(self):
        code = bytes.fromhex("0f4a88d20f69a9f2940e0091730600f1c1ffff54ef031faa")
        mark = b"XNU Mach: B noncooperative stack TLS task restored\n"
        irq = b"GLENDA:KHI sample count=2 pc_offset=12 stack_depth=1024 invalid=0\n"
        self.assertEqual(check.task_sample(mark + irq, code, True, True)["interrupts"], 2)
        self.assertIsNone(check.task_sample(mark, code, True, False))
        for bad in (b"", irq + irq, irq.replace(b"count=2", b"count=0"),
                    irq.replace(b"offset=12", b"offset=24"), irq.replace(b"offset=12", b"offset=9"),
                    irq.replace(b"1024", b"17"), irq.replace(b"1024", b"65536"),
                    irq.replace(b"invalid=0", b"invalid=1")):
            with self.assertRaises(RuntimeError):
                check.task_sample(mark + bad, code, True, True)
        for flat in (code + code, code[1:]):
            with self.assertRaises(RuntimeError):
                check.task_sample(mark + irq, flat, True, True)
        with self.assertRaises(RuntimeError):
            check.task_sample(mark + irq, code, True, False)
