"""Reject malformed retirement, missing COW and absent reclamation records."""
import unittest

from file_views import retired


class ForkRanges(unittest.TestCase):
    def test_retirement(self):
        cpu = b"GLENDA:CPU_DRAIN cpu=0 issued=9 posted=9 received=9 discarded=0\n"
        cow = b"GLENDA:USER_COW faults=106\n"
        mem = b"GLENDA:MEMORY_RETURNED bytes=132120576\n"
        raw = cpu + cow + mem
        retired(raw, 1)
        for altered in (cow + mem, raw + cpu, raw + mem,
                        raw.replace(b"cpu=0", b"cpu=1"), raw.replace(b"posted=9", b"posted=8"),
                        raw.replace(b"discarded=0", b"discarded=1"), cpu + mem, cpu + cow,
                        raw.replace(b"=106", b"=0"), raw.replace(b"=132120576", b"=0")):
            with self.assertRaises(RuntimeError):
                retired(altered, 1)


if __name__ == "__main__":
    unittest.main()
