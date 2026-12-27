"""Offline storage report checks. No image, hypervisor or writable fixture needed."""

from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import runtime_report as report


EPOCH = "GLENDA:PARTITION epoch=7 roles=0x1"
COLLECT = "GLENDA:IO_RECEIPT ticket=1 cpu=0 op=6 offset=0 bytes=0 vectors=1 waits=1"
FLUSH = "GLENDA:FLUSH status=0"


def call(i):
    ident = f"id={i} slot={i} tid={i+2}"
    return (f"GLENDA:IO_PENDING {ident} generation=7",
            f"GLENDA:IO_STORED {ident} generation=7",
            f"GLENDA:IO_RESUME {ident} turns=1 leases=2 peers=1 overlap=1 cancel=0 status=0")


P, S, R = call(1)
Q, T, U = call(2)


class Receipts(unittest.TestCase):
    def test_out_of_order(self):
        lines = [EPOCH, P, COLLECT, FLUSH, S, Q, COLLECT, FLUSH, U, R]
        self.assertEqual(report.receipts(lines), dict(delivered=2, stored=1))
        self.assertEqual(report.mutations(lines), 8)

    def test_dependent(self):
        lines = [EPOCH, P, COLLECT, COLLECT, FLUSH, S, R]
        self.assertEqual(report.receipts(lines, True), dict(delivered=1, stored=1))
        self.assertEqual(report.mutations(lines, True), 8)
        with self.assertRaises(RuntimeError):
            report.receipts(lines)

    def test_direct(self):
        lines = [EPOCH, P, COLLECT, FLUSH, R]
        self.assertEqual(report.receipts(lines), dict(delivered=1, stored=0))
        self.assertEqual(report.mutations(lines), 0)

    def test_corruption(self):
        for tail in ([P, FLUSH, S, R], [P, COLLECT, S, FLUSH, R], [P, COLLECT, FLUSH, S],
                     [P, COLLECT, FLUSH, U], [P, COLLECT, FLUSH, R, R],
                     [P, COLLECT, FLUSH, S, Q.replace("slot=2", "slot=1"), COLLECT, FLUSH, U, R],
                     [P, COLLECT, FLUSH, S, Q.replace("tid=4", "tid=3"), COLLECT, FLUSH, U, R],
                     [EPOCH, P, COLLECT, FLUSH, R]):
            with self.subTest(tail=tail), self.assertRaises(RuntimeError):
                report.receipts([EPOCH] + tail)


class Binding(unittest.TestCase):
    def test_duplicate_manifest(self):
        with self.assertRaises(RuntimeError):
            report.load('{"arch":"x86_64","arch":"x86_64"}')

    def test_architecture(self):
        with TemporaryDirectory() as td:
            d = Path(td)
            (d / "inputs.json").write_text('{"arch":"loongarch64"}')
            with self.assertRaises(RuntimeError):
                report.replay(d, "x86_64", "worker")
            (d / "probe").write_bytes(b"\x7fELF\x02\x01" + bytes(12) + b"\x3e\0")
            report.check_probe(d, "probe", "x86_64")
            with self.assertRaises(RuntimeError):
                report.check_probe(d, "probe", "loongarch64")

    def test_roles(self):
        pair = dict(worker=1, staged=2)
        for paths in ({"worker": 1}, dict(pair, grant=3), dict(pair, cancel=4)):
            with self.assertRaises(RuntimeError):
                report.summarize("aarch64", paths)

    def test_mixed(self):
        base = dict(size=4096, image="a", disk="b", plic_runtime="c", plic_worker="d")
        staged = dict(base, async_flush=True, continuations=2)
        for key in ("size", "image", "disk", "plic_runtime", "plic_worker", "continuations",
                    "async_flush"):
            with self.subTest(key=key), patch.object(report, "check_probe"), patch.object(
                    report, "replay", side_effect=[dict(inputs=base),
                                                   dict(inputs={**staged, key: 42})]):
                with self.assertRaises(RuntimeError):
                    report.summarize("aarch64", dict(worker=1, staged=2))

    def test_same_image(self):
        groups = {"aarch64": {}, "x86_64": {}}
        with patch.object(report, "summarize", return_value=dict(image="a", runs=1)):
            self.assertEqual(report.aggregate(groups, set(), True)["runtime_runs"], 2)
            with self.assertRaises(RuntimeError):
                report.aggregate(groups, {"x86_64"}, True)
        with patch.object(report, "summarize", side_effect=[dict(image="a"), dict(image="b")]):
            with self.assertRaises(RuntimeError):
                report.aggregate(groups, set(), True)


if __name__ == "__main__":
    unittest.main()
