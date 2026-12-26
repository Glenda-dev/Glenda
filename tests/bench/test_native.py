"""Reject truncated, mislabelled and duplicated native IPC measurements."""
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import native


def sample():
    lines = ["GLENDA:ENTRY", "GLENDA:TIMER", "GLENDA:ISOLATION",
             native.USER_CALL, native.USER_SHORT, "GLENDA:USER_REPLY",
             "GLENDA:IPC_BENCH hz=62500000 warmup=16 samples=128 rounds=145"]
    for i, mode in enumerate(("short", "call", "call", "short")):
        ticks = ",".join(["100" if mode == "short" else "150"] * 8)
        for j in range(16):
            lines.append(f"GLENDA:IPC_TICKS block={i} mode={mode} row={j} ticks={ticks}")
    lines.extend(["GLENDA:IPC_END deliveries=584", "GLENDA:USER_CANCEL", "GLENDA:USER", "GLENDA:PASS"])
    return ("\r\n".join(lines) + "\r\n").encode()


class Measurement(unittest.TestCase):
    def test_clock_and_rank(self):
        stats = native.parse(sample())
        self.assertEqual(stats["hz"], 62_500_000)
        self.assertEqual(stats["short"]["p50"], 1600)
        self.assertEqual(stats["call"]["p99"], 2400)
        self.assertEqual(native.quantiles(range(100, 0, -1)),
                         dict(p50=50, p95=95, p99=99, max=100))

    def test_bad_rows(self):
        baseline = sample()
        for old, new in [(b"hz=62500000", b"hz=0"),
                         (b"hz=62500000", b"hz=100000000001"), (b"samples=128", b"samples=127"),
                         (b"row=10", b"row=9"), (b"mode=short", b"mode=call"),
                         (b"ticks=100", b"ticks=0"), (b"ticks=100,", b"ticks="),
                         (b"ticks=100", b"ticks=18446744073709551616"),
                         (b"deliveries=584", b"deliveries=583"),
                         (b"GLENDA:PASS", b"GLENDA:FAIL"), (b"GLENDA:TIMER", b"")]:
            with self.subTest(old=old, new=new), self.assertRaises(RuntimeError):
                native.parse(baseline.replace(old, new, 1))
        for tail in (b"GLENDA:FAIL timer\n", b"GLENDA:IPC_TICKS\n", b"GLENDA:IPC_END\n", baseline):
            with self.assertRaises(RuntimeError):
                native.parse(baseline + tail)

    def test_four_isa_rotation(self):
        arches = native.FOUR
        rows = list(native.order(4, False, arches))
        self.assertEqual(len(rows), 16)
        for pos in range(4):
            self.assertEqual({arch for _, arch, _ in rows[pos::4]}, set(arches))
        self.assertEqual(list(native.order(2, True, native.targets(arches, "loongarch64"))), [
            (0, "loongarch64", "base"), (0, "loongarch64", "trial"),
            (1, "loongarch64", "trial"), (1, "loongarch64", "base")])
        with self.assertRaises(RuntimeError):
            native.targets(native.ARCHES, "loongarch64")

    def test_replay_scope(self):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            folder = root / "base"
            folder.mkdir()
            (folder / "glenda.img").write_bytes(b"test")
            (folder / "slices.json").write_bytes(native.encode(dict.fromkeys(native.FOUR)))
            log = folder / "loongarch64-0.serial"
            log.write_bytes(sample())
            meta = dict(boots=1, paired=False, media_arches=native.FOUR, only="loongarch64",
                        platforms={"loongarch64": {"accelerator": "tcg"}})

            def replay(arches, **changes):
                (root / "environment.json").write_bytes(native.encode(dict(meta, **changes)))
                with patch.object(native, "media_arches", return_value=arches):
                    return native.replay(root)

            self.assertEqual(list(replay(native.FOUR)["results"]), ["loongarch64"])
            with self.assertRaises(RuntimeError):
                replay(native.ARCHES)
            for wrong in (dict(only=None), dict(only="riscv64"),
                          dict(platforms={"loongarch64": {"accelerator": "kvm"}})):
                with self.assertRaises(RuntimeError):
                    replay(native.FOUR, **wrong)
            for arch in native.ARCHES:
                (folder / f"{arch}-0.serial").write_bytes(sample())
            with self.assertRaises(RuntimeError):
                replay(native.FOUR)
            meta.update(only=None, platforms=dict.fromkeys(native.FOUR, {"accelerator": "tcg"}))
            self.assertEqual(set(replay(native.FOUR)["results"]), set(native.FOUR))
            # The original report contains neither scope field.
            log.unlink()
            del meta["media_arches"], meta["only"], meta["platforms"]["loongarch64"]
            self.assertEqual(replay(native.ARCHES)["environment"], meta)
            with self.assertRaises(RuntimeError):
                replay(native.FOUR)

    def test_alternating_order_and_three_isa_rotation(self):
        order = list(native.order(4, True))
        self.assertEqual(len(order), 24)
        for i in range(4):
            rows = order[6*i:6*i+6]
            self.assertEqual(rows[0][1], native.ARCHES[i % 3])
            self.assertEqual({r[1] for r in rows}, set(native.ARCHES))
            for j in range(0, 6, 2):
                (trial, arch, first), (k, peer, second) = rows[j:j+2]
                self.assertEqual((trial, arch), (k, peer))
                self.assertEqual((first, second),
                                 ("trial", "base") if i % 2 else ("base", "trial"))


if __name__ == "__main__":
    unittest.main()
