"""Independent rejection cases for the per-CPU shutdown ledger."""
from pathlib import Path
import sys
import unittest

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
from receipts import drain  # noqa: E402


class Receipts(unittest.TestCase):
    def test_ledger(self):
        lines = [
            "GLENDA:CPU_QUEUE cpu=0 high=1 deferred=0",
            "GLENDA:CPU_QUEUE cpu=1 high=2 deferred=1",
            "GLENDA:CPU_COMPLETIONS cpu=0 turns=1 drained=2 remote=1 batch=2 high=1 dwell_ns=10 limit=4",
            "GLENDA:CPU_COMPLETIONS cpu=1 turns=1 drained=1 remote=0 batch=1 high=2 dwell_ns=16 limit=4",
            "GLENDA:CPU_DRAIN cpu=0 issued=1 posted=1 received=1 discarded=0",
            "GLENDA:CPU_DRAIN cpu=1 issued=3 posted=3 received=3 discarded=1",
        ]
        self.assertEqual(len(drain(lines, {0, 1}, 2, 4)), 2)
        cases = [lines[:-1], lines + lines[:1]]
        for a, b in (("issued=3", "issued=1"), ("posted=3", "posted=0"),
                     ("received=3", "received=2"), ("discarded=1", "discarded=0"),
                     ("remote=1", "remote=3"), ("batch=2", "batch=1"),
                     ("limit=4", "limit=8"), ("high=2", "high=3"),
                     ("turns=1", "turns=0"), ("cpu=1", "cpu=2")):
            cases.append([s.replace(a, b) for s in lines])
        for bad in cases:
            with self.assertRaises(RuntimeError):
                drain(bad, {0, 1}, 2, 4)
