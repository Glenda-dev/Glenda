"""Synthetic rejection tests for the Alpine SMP startup boundary."""
import unittest

from smp import verify_startup


def sequence():
    return [
        "root=0x4000 direct_bytes=4096 cpus=4", "GLENDA:APPROVED",
        "GLENDA:AP index=1 apic=1 root=0x4000",
        "GLENDA:AP index=2 apic=2 root=0x4000",
        "GLENDA:AP index=3 apic=4 root=0x4000",
        "GLENDA:SIPI_RETIRED",
        "GLENDA:CALL_REMOTE peers=3 immediate=3 deferred=3",
        "GLENDA:QUIESCENT peers=3", "GLENDA:SMP", "online=4 boot_hwid=0",
        *(f"GLENDA:RESIDENT service{i} h={i} entry=0x1000" for i in range(1, 25)),
    ]


class Boundary(unittest.TestCase):
    def verify(self, lines):
        return verify_startup("x86_64", 4, "\r\n".join(lines).encode(), "sample")

    def test_valid(self):
        self.assertEqual(self.verify(sequence()), 0)

    def test_incomplete_or_out_of_order(self):
        for i in range(11):
            with self.subTest(index=i):
                rows = sequence()
                del rows[i]
                with self.assertRaises(RuntimeError):
                    self.verify(rows)
        for i in (0, 1, 6, 7, 8, 9, 10):
            rows = sequence()
            rows.insert(i, rows[i])
            with self.assertRaises(RuntimeError):
                self.verify(rows)
        rows = sequence()
        rows.insert(7, rows.pop(10))
        with self.assertRaises(RuntimeError):
            self.verify(rows)


if __name__ == "__main__":
    unittest.main()
