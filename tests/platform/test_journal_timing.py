"""Offline interval and receipt accounting, including zero overlap."""

from pathlib import Path
import unittest
from unittest.mock import patch

import runtime_platform
import plic_journal

from plic_journal import intersection, root_devices, timing


class JournalOptions(unittest.TestCase):
    def test_repeated_options(self):
        for pair in ("--arch x86_64", "--commit all", "--load", "--trace", "--writeback", "--refill",
                     "--write-iops 30", "--image img", "--min-free 0", "--sysroot s", "--root r"):
            argv = ["journal", "--replay", "raw"] + pair.split()*2
            with self.subTest(pair=pair), patch("sys.argv", argv), patch("sys.stderr"), self.assertRaises(SystemExit):
                plic_journal.main()

    def test_replay_arch(self):
        summary = '{"inputs":{"arch":"aarch64","commit_write":true}}'
        for argv in ([], ["--arch", "aarch64"], ["--arch", "riscv64"]):
            with patch("sys.argv", ["journal", "--replay", "raw", "--commit", *argv]), \
                    patch.object(plic_journal, "replay", return_value=summary), \
                    patch.object(Path, "read_text", return_value=summary), patch("sys.stdout"):
                if "riscv64" in argv:
                    with self.assertRaisesRegex(RuntimeError, "architecture"):
                        plic_journal.main()
                else:
                    plic_journal.main()

    def test_incompatible_options(self):
        for words in ("--trace", "--refill --commit", "--writeback --refill", "--load",
                      "--write-iops 30", "--commit all --trace --load --write-iops 0"):
            argv = ["journal", "--report", "out", "--image", "img", *words.split()]
            with self.subTest(words=words), patch("sys.argv", argv), patch("sys.stderr"), \
                    patch.object(Path, "mkdir"), patch.object(plic_journal, "launch") as launch, \
                    self.assertRaises(SystemExit):
                plic_journal.main()
            launch.assert_not_called()


class Timing(unittest.TestCase):
    def test_trace_requires_audit(self):
        def firmware(*args):
            return ["-m", "1024", "-accel", "tcg"]

        with patch.object(runtime_platform, "firmware", firmware):
            for arch in runtime_platform.LABEL:
                for trace in (False, True):
                    options = runtime_platform.command(
                        arch, Path("boot"), Path("."), [], commit="all", trace=trace)[-1].split()
                    self.assertIn("glenda.log=audit", options)
                    self.assertEqual("glenda.blk.trace=1" in options, trace)
                    self.assertEqual("-v" in options, not trace)

    def test_exclusions_and_union(self):
        users = [(0, 0, 3, 10, 100), (1, 1, 2, 20, 95),
                 (2, 3, 1, 40, 70), (3, 2, 4, 20, 60), (4, 2, 4, 80, 120)]
        self.assertEqual(intersection(30, 90, 0, 2, users), 50)
        self.assertEqual(intersection(30, 90, 0, 2, users[:2]), 0)
        self.assertEqual(intersection(120, 125, 0, 2, users), 0)

    def test_fixed_work(self):
        rows = dict(IO_TIMING=[(50, 1000000, 3, 2)], ROOT_READ=[(10, 1000000)],
                    IO_WINDOW=[(51, 5, 4096, 100, 150), (52, 7, 32768, 200, 300)],
                    IO_USER=[(53, 1, 1, 40, 340), (54, 2, 3, 40, 110), (55, 3, 3, 120, 310)])
        transfers = [(2, (12, 5, 0, 5, 4096)), (3, (13, 7, 3, 5, 32768))]
        report = timing(lambda k, _: rows[k], transfers, 49, 56, True)
        self.assertEqual([r["shared_ticks"] for r in report["windows"]], [30, 0])
        rows["IO_USER"][-1] = (55, 3, 4, 120, 310)
        with self.assertRaises(RuntimeError):
            timing(lambda k, _: rows[k], transfers, 49, 56, True)

    def test_write_rate(self):
        for arch in runtime_platform.LABEL:
            raw = root_devices(arch, Path("disk"), None)
            limited = root_devices(arch, Path("disk"), 30)
            changed, = [(a, b) for a, b in zip(raw, limited, strict=True) if a != b]
            self.assertIn(",id=root,", changed[0])
            self.assertEqual(changed[1], changed[0] + ",iops_wr=30")
            with self.assertRaises(RuntimeError):
                root_devices(arch, Path("disk"), 0)

    def test_timing(self):
        rows = dict(IO_TIMING=[(50, 1000000, 2, 2)], ROOT_READ=[(10, 1000000)],
                    IO_WINDOW=[(51, 5, 4096, 100, 150), (52, 7, 32768, 200, 300)],
                    IO_USER=[(53, 2, 1, 40, 140), (54, 2, 1, 180, 330)])
        transfers = [(2, (12, 5, 3, 5, 4096)), (3, (13, 7, 2, 5, 32768))]

        def calculate(**updates):
            return timing(lambda key, _: updates.get(key, rows[key]), transfers, 49, 55)

        result = calculate()
        self.assertEqual([w["shared_ticks"] for w in result["windows"]], [40, 0])
        self.assertEqual((result["total_ns"], result["shared_ns"]), (150000, 40000))
        for change in (dict(IO_USER=rows["IO_USER"][:1]),
                       dict(IO_USER=rows["IO_USER"][::-1]),
                       dict(IO_WINDOW=rows["IO_WINDOW"][::-1]),
                       dict(IO_WINDOW=[rows["IO_WINDOW"][0]] * 2),
                       dict(ROOT_READ=[(10, 1000001)])):
            with self.subTest(change=change), self.assertRaises(RuntimeError):
                calculate(**change)


if __name__ == "__main__":
    unittest.main()
