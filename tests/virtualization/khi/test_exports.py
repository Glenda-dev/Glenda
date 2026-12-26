"""Negative receipt tests only. These strings are never reported as boots."""
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check


class Exports(unittest.TestCase):
    def test_distinct_scopes(self):
        tools = [dict(principal=i, sha256="a"*64) for i in range(3)]
        rows = [(4, 10, 1, 1, 2), (5, 7, 3, 1, 1), (6, 3, 2, 0, 1)]
        trace = ("GLENDA:MANAGER running state_seq=3\n" + "".join(
            f"GLENDA:EXPORT el=0 slot={i} principal={i} b2={n} paired={p} "
            f"replay={r} denied={d} retired=1 image={'a'*64}\n"
            for i, n, p, r, d in rows) + "KHI tunnel echoed KHR1").encode()
        self.assertEqual(len(check.export_clients(trace, tools, True)), 3)
        for bad in (trace + trace, trace.replace(b"principal=4", b"principal=1"),
                    trace.replace(b"paired=2", b"paired=1"),
                    trace.replace(b"replay=1", b"replay=0"),
                    trace.replace(b"image=a", b"image=b"),
                    trace.replace(b"denied=2", b"denied=0")):
            with self.assertRaises(RuntimeError):
                check.export_clients(bad, tools, True)
        with self.assertRaises(RuntimeError):
            check.export_clients(trace, tools, False)
