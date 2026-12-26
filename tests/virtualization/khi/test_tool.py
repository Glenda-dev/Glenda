"""Verifier negative cases. No boot evidence is generated here."""
import hashlib
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check


class Clients(unittest.TestCase):
    def test_fail_closed(self):
        digest = hashlib.sha256(b"tool").hexdigest()
        log = (f"GLENDA:TOOL el=0 role=launch principal=41 b2=16 d87=1 replay=3 denied=0 console=0 imports=0 crossed=0 retired=1 image={digest}\r\n"
               "GLENDA:MANAGER running state_seq=3\n"
               f"GLENDA:TOOL el=0 role=audit principal=52 b2=9 d87=1 replay=2 denied=2 console=0 imports=2 crossed=7 retired=1 image={digest}\n"
               f"GLENDA:TOOL el=0 role=terminal principal=63 b2=5 d87=1 replay=0 denied=1 console=108 imports=0 crossed=0 retired=1 image={digest}\n").encode()
        self.assertEqual(check.clients(log, b"tool")[2]["console_bytes"], 108)
        self.assertEqual(check.clients(b"", None), [])
        for image in [None, b"different"]:
            with self.assertRaises(RuntimeError):
                check.clients(log, image)
        for bad in [log + log, log.replace(b"52 b2", b"41 b2"),
                    log.replace(b"denied=2", b"denied=1"), log.replace(b"crossed=7", b"crossed=0"), log.replace(b"108 ", b"4097 "),
                    log.replace(b"108 ", b"0 "), log.replace(b"replay=3", b"replay=2"),
                    log.replace(b"running", b"starting"),log.replace(b"el=0", b"el=2")]:
            with self.assertRaises(RuntimeError):
                check.clients(bad, b"tool")
