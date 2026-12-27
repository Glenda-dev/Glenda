#!/usr/bin/env python3
"""Offline two-release checks on real KHP pairs. No guest is started."""
import argparse
from pathlib import Path
import tempfile
import unittest

import check


class Releases(unittest.TestCase):
    def test_markers(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            marker = root / "mach.version"
            for tag, version in check.VERSIONS.items():
                marker.write_text(version + "\n")
                self.assertEqual(check.source_profile(root, tag), version)
                if version == check.VERSION:
                    self.assertEqual(check.source_profile(root, None), check.VERSION)
                else:
                    with self.assertRaises(ValueError):
                        check.source_profile(root, None)
                for altered in (version[:-1], version.replace(tag, "xnu"), version * 2):
                    marker.write_text(altered + "\n")
                    with self.assertRaises(ValueError):
                        check.source_profile(root, tag)

    def test_control(self):
        initial = dict(khb_sha256="a"*64, seq=125)
        for common, frozen in [(True, False), (False, True), (True, True)]:
            check.compare_control(initial, dict(initial), common, frozen)
            with self.assertRaises(RuntimeError):
                check.compare_control(initial, dict(initial, khb_sha256="b"*64), common, frozen)
        with self.assertRaises(RuntimeError):
            check.compare_control(initial, dict(initial, seq=124), True, True)

    def test_pairs(self):
        for root, tag in ((args.default, None), (args.frozen, "xnu-12377.1.9")):
            frozen = check.source_profile(root, tag) == check.FROZEN
            for stem, _, _ in check.MODES:
                with self.subTest(root=root, stem=stem):
                    meta = check.verify(root, stem)
                    self.assertEqual(meta["workload"], check.MACH)
                    self.assertEqual(meta["linked_hook_objects"], 2)
                    params = ((root / f"{stem}.elf").read_bytes(), (root / f"{stem}.bin").read_bytes(),
                              int(meta["entry"], 16), meta["rx_bytes"])
                    check.linked_xnu(*params, legacy=frozen)
                    with self.assertRaises(ValueError):
                        check.linked_xnu(*params, legacy=not frozen)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("default", type=Path, help="xnu-12377.121.6 output directory")
    parser.add_argument("frozen", type=Path, help="xnu-12377.1.9 output directory")
    args = parser.parse_args()
    unittest.main(argv=[__file__])
