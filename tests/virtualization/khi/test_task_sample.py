"""Offline checker negative cases. Not boot results."""
import struct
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
        hw = b"GLENDA:KHI EL1 sample count=3 min_pc=8 max_pc=20 sp_offset=68608 invalid=0\n"
        khp = bytes(144) + struct.pack("<4Q", 0x40001000, 0, 0, 65536)
        self.assertEqual(check.task_sample(mark + hw, code, True, False, khp)["stack_depth"], 1024)
        for bad in (b"", hw * 2, hw + irq, hw.replace(b"max_pc=20", b"max_pc=24"),
                    hw.replace(b"68608", b"69648"),
                    hw.replace(b"68608", b"2048"), hw.replace(b"invalid=0", b"invalid=1")):
            with self.assertRaises(RuntimeError):
                check.task_sample(mark + bad, code, True, False, khp)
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


class Neon(unittest.TestCase):
    def test_neon(self):
        line = b"XNU Mach: NEON bytes=520 first=0 A=1 B=2 control=3 retired=0 slot=520 short=denied\n"
        irq = b"GLENDA:KHI NEON sampled=25\r\n"
        task = {"interrupts": 25}
        self.assertEqual(check.neon_sample(line + irq, True, task), 25)
        self.assertEqual(check.neon_sample(line, True, None), 0)
        self.assertEqual(check.neon_sample(b"", False, task), 0)
        for bad in (irq, line, line + irq * 2, line + irq.replace(b"25", b"24"),
                    line.replace(b"slot=520", b"slot=528") + irq,
                    line.replace(b" short=denied", b"") + irq,
                    line.replace(b"retired=0", b"retired=1") + irq):
            with self.subTest(bad=bad), self.assertRaises(RuntimeError):
                check.neon_sample(bad, True, task)
