"""Offline rejection tests for the hardware completion proof."""
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import spi


class Completion(unittest.TestCase):
    def test_paths(self):
        plain = b"GLENDA:KHI SPI64 kind=0 changes=6 bells=0 wakes=0\r\n"
        linked = plain.replace(b"kind=0", b"kind=2") + (
            b"GLENDA:LINKS root=1 traps=7 exits=7 bells=0 wakes=0 lines=6 retired=1 stale=1\r\n")
        self.assertEqual(spi.sample(plain, 0), 6)
        self.assertEqual(spi.sample(linked, 2), 6)
        for bad in (plain, linked * 2, linked.replace(b"lines=6", b"lines=4"),
                    linked.replace(b"changes=6", b"changes=5"),
                    linked.replace(b"bells=0", b"bells=1"),
                    linked.replace(b"stale=1", b"stale=0"),
                    linked.replace(b"exits=7", b"exits=6")):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                spi.sample(bad, 2)
