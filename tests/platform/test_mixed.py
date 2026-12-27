"""Replay the recorded QEMU matrices and reject corrupted evidence."""

import json
from pathlib import Path
import tempfile
import unittest

from mixed import ARCHES, replay


def sample(arch):
    return Path(__file__).with_name(f"mixed-{arch}.json")


class MatrixTest(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.file = Path(tmp.name) / "report.json"

    def test_originals(self):
        for arch in ARCHES:
            self.assertEqual(replay(sample(arch), arch), arch)

    def test_identity(self):
        with self.assertRaisesRegex(RuntimeError, "unexpected architecture"):
            replay(sample("aarch64"), "riscv64")
        self.file.write_bytes(b"wrong ESP")
        with self.assertRaisesRegex(RuntimeError, "image digest mismatch"):
            replay(sample("aarch64"), image=self.file)

    def test_duplicate_key(self):
        raw = sample("aarch64").read_text().replace("{", '{"arch":"aarch64",', 1)
        self.file.write_text(raw)
        with self.assertRaisesRegex(RuntimeError, "duplicate report field"):
            replay(self.file)

    def test_tampering(self):
        def change_transport(cases):
            cases["5"]["events"][1] = cases["0"]["events"][1]

        def change_bdf(cases):
            lines = cases["7"]["events"]
            lines[1] = lines[1].replace("bdf=0x58", "bdf=0x8")

        for arch in ARCHES:
            for name, mutate in {
                "case": lambda c: c.pop("2"),
                "duplicate": lambda c: c.update({"duplicate-rng": "timeout"}),
                "transport": change_transport,
                "bdf": change_bdf,
                "irq": lambda c: c["0"]["events"].pop(),
                "ssh": lambda c: c["1"].update(ssh=1),
                "readback": lambda c: c["3"].update(ext4_readback=False),
            }.items():
                with self.subTest(arch=arch, field=name):
                    report = json.loads(sample(arch).read_text())
                    mutate(report["cases"])
                    self.file.write_text(json.dumps(report))
                    with self.assertRaises(RuntimeError):
                        replay(self.file)


if __name__ == "__main__":
    unittest.main()
