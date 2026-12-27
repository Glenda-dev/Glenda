"""Offline parser cases. These fragments are not startup evidence."""
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check


class Deferred(unittest.TestCase):
    def test_detach(self):
        reset = b"XNU Mach: deferred sector completed reset retained sentinel\n"
        detach = b"XNU Mach: block detached catalog=68 next=3 closed used=1 untouched=512\n"
        host = b"GLENDA:KHI deferred published=1 stale=2\r\n"
        cancel = b"XNU Mach: detach pending busy cancel polls=2 forgotten restored=2 catalog=67\n"
        data = reset + cancel + detach + host
        check.deferred_sample(data, True)
        check.deferred_sample(b"", False)
        for bad in (data + host, reset + detach + host, data.replace(b"polls=2", b"polls=1"), reset + host, detach + reset + host,
                    data.replace(b"stale=2", b"stale=1"),
                    data.replace(b"next=3", b"next=2"),
                    data.replace(b"used=1", b"used=2"),
                    data.replace(b"untouched=512", b"untouched=5120")):
            with self.subTest(bad=bad), self.assertRaises(RuntimeError):
                check.deferred_sample(bad, True)
        with self.assertRaises(RuntimeError):
            check.deferred_sample(data, False)
