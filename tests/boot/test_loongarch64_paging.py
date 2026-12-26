"""Offline negative checks for paired LoongArch TLB entries."""
import unittest

from loongarch64_paging import check_pair


class PairedRefill(unittest.TestCase):
    def test_geometry_and_permissions(self):
        high = 0xffff800010200000
        even = 0x4000000010200013
        odd = even + (1 << 20)
        self.assertTrue(check_pair([high, 20, even, odd]))
        self.assertFalse(check_pair([0x10000, 12, 0, 0]))
        for bad in ([high, 21, even, odd], [high, 20, odd, even],
                    [high, 20, even, even], [0x10200000, 20, even, odd]):
            with self.subTest(bad=bad), self.assertRaises(RuntimeError):
                check_pair(bad)
        for bit in (0, 1, 2, 3, 4, 5, 6, 12, 19, 20, 48, 61, 62, 63):
            with self.subTest(bit=bit), self.assertRaises(RuntimeError):
                check_pair([high, 20, even ^ (1 << bit), odd ^ (1 << bit)])
