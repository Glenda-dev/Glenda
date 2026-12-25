"""Small synthetic traces for the host IPC replay checks."""
import gzip
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import call


class ReplayTests(unittest.TestCase):
    def setUp(self):
        self.enterContext(patch.multiple(call, ROUNDS=2, COUNT=2))
        self.out = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.raw = b"20\n0 1 1 1 1 1 1 1 1 8\n0 1 1 1 1 1 1 1 1 8\n"
        self.meta = dict(topology=[dict(cpu=0), dict(cpu=1)], rounds=2, warmup=call.WARM,
                         measured=2, rows=[])
        for r, order in call.schedule([0, 1]):
            (self.out / f"micro-{r}.txt").write_text("".join(
                f"test micro::{k} ... bench: 1.25 ns/iter\n" for k in call.MICRO
            ) + "test result: ok.\n")
            for peer, mode in order:
                (self.out / f"{r}-{peer}-{mode}.gz").write_bytes(gzip.compress(self.raw))
                self.meta["rows"].append(dict(round=r, peer=peer, mode=mode, sha256=call.sha(self.raw)))

    def replay(self):
        (self.out / "meta.json").write_text(json.dumps(self.meta))
        return call.replay(self.out)

    def test_tails_and_throughput(self):
        self.assertEqual(call.quantiles(range(1, 1001)), [500, 950, 990, 999])
        cases = self.replay()["cases"]
        self.assertEqual(cases["1-call"]["ns"]["total"], [8] * 4)
        self.assertEqual(cases["0-queue"]["median_ops_s"], 100000000)
        self.assertNotIn("1-short", cases)

    def test_shifted_round(self):
        self.meta["rows"].reverse()
        with self.assertRaisesRegex(ValueError, "order"):
            self.replay()

    def test_changed_hash(self):
        self.meta["rows"][0]["sha256"] = "0" * 64
        with self.assertRaisesRegex(ValueError, "hash"):
            self.replay()

    def test_bad_intervals_even_with_updated_digest(self):
        for raw in (self.raw.replace(b"1 8", b"1 7"), self.raw.replace(b"20", b"12"),
                    self.raw.splitlines(keepends=True)[0]):
            self.meta["rows"][0]["sha256"] = call.sha(raw)
            (self.out / "0-0-short.gz").write_bytes(gzip.compress(raw))
            with self.assertRaises(ValueError):
                self.replay()


if __name__ == "__main__":
    unittest.main()
