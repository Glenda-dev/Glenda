"""Offline validation for hosted handoff and retirement records."""
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check


class HostedStop(unittest.TestCase):
    def test_balance(self):
        line = (b"GLENDA:KHI hosted STW entries=42 irq=7 reachable=2 reclaimed=1 "
                b"released=2 stale=1 denied=1\r\n")
        self.assertEqual(check.hosted_stop(line, 49, 7), 42)
        for bad in (b"", line * 2, line.replace(b"entries=42", b"entries=49"),
                    line.replace(b"irq=7", b"irq=0"), line.replace(b"released=2", b"released=1"),
                    line.replace(b"stale=1", b"stale=0"), line.replace(b"denied=1", b"denied=10")):
            with self.subTest(bad=bad), self.assertRaises(RuntimeError):
                check.hosted_stop(bad, 49, 7)
