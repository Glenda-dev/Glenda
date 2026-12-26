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

    def test_disconnected_caller(self):
        principals = [dict(principal=i) for i in range(1,7)]
        log = (b"GLENDA:EXPORT el=0 slot=4 example\n"
               b"GLENDA:EXPORT_CUT el=0 principal=7 pending=2 posted=2 revoked=1 send_drained=2 roots_retired=1\r\n"
               b"GLENDA:EXPORT_DRAIN principal=7 disposition=closed published=0 retry=0 serial=3\r\n"
               b"KHR1 replies 2 3 1 revoked file closed\n"
               b"GLENDA:EXPORT el=0 slot=5 example\n")
        self.assertEqual(check.disconnect_proof(log,principals,True)['principal'],7)
        for bad in (log+log,log.replace(b'principal=7',b'principal=5'),
                    log.replace(b'principal=7',b'principal=8',1),
                    log.replace(b'published=0',b'published=1'),
                    log.replace(b'retry=0',b'retry=1'),
                    log.replace(b'2 3 1',b'1 2 3'),
                    log.replace(b'revoked=1',b'revoked=0')):
            with self.assertRaises(RuntimeError):
                check.disconnect_proof(bad,principals,True)
        with self.assertRaises(RuntimeError):
            check.disconnect_proof(log,principals,False)
