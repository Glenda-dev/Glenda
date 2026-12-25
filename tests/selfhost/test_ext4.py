"""Reject incomplete or incompatible ext4 benchmark recordings."""

import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import ext4


class Replay(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.path = Path(directory.name)
        self.rows = ["EXT 65536 1 2 3 4"]*3 + ["EXT 4194304 5 6 7 8"]*3
        mock = patch.object(ext4, "payload", return_value=b"abc")
        mock.start()
        self.addCleanup(mock.stop)

    def fixture(self, name, rows, *, end=8, machine="virt", seq=2):
        path = self.path / name
        run = path / "run"
        run.mkdir(parents=True)
        (path / "vmprobe").write_bytes(b"probe")
        serial = run / "serial.log"
        text = "\n".join([*rows, "GLENDA_VM_PASS", "G_0123456789=0", ""])
        serial.write_text(text + f"GLENDA:COMMIT seq=1 blocks=4\nGLENDA:COMMIT seq={seq} blocks=6\n"
                          "GLENDA:FLUSH status=0\nGLENDA:SYNC_STATS count=1 barriers=6 total_ns=9\n"
                          "GLENDA:MEMORY_RETURNED bytes=1\nGLENDA:ENVIRONMENT_REAPED\n")
        command = "/vmprobe; printf '\\n%s=%s\\n' G_0123456789 \"$?\"\n"
        (run / "input.json").write_text(json.dumps([dict(offset=0, data=command),
                                                    dict(offset=len(text), data="exit 0\n")]))
        (run / "launch.json").write_text(json.dumps(dict(arch="aarch64", image=name,
                                                         command=["-machine", machine])))
        (run / "result.json").write_text(json.dumps(dict(returncode=0, serial=ext4.digest(serial))))
        journal = dict(sequence=3, start=0, needs_recovery=False,
                       headers=[[32802, ext4.MAGIC, 1, 2], [32801+end, ext4.MAGIC, 2, 2]])
        (path / "ext4.json").write_text(json.dumps(dict(
            mode="cycle", program=ext4.digest(path / "vmprobe"), journal=journal,
            base="disk", fsck=0, output=ext4.hashlib.sha256(b"abcabc").hexdigest())))
        return path

    def test_complete_pair(self):
        result = ext4.compare_runs(self.fixture("base", self.rows), self.fixture("trial", self.rows))
        self.assertEqual(result["trial"]["medians_us"], [[1, 2, 3, 4], [5, 6, 7, 8]])

    def test_workload(self):
        for j, rows in enumerate([self.rows[:-1], self.rows*2, self.rows + ["OVERWRITE 0 1"]]):
            with self.assertRaises(RuntimeError):
                ext4.replay(self.fixture(str(j), rows))

    def test_journal(self):
        for j, args in enumerate([dict(end=9), dict(seq=3)]):
            with self.assertRaises(RuntimeError):
                ext4.replay(self.fixture(str(j), self.rows, **args))

    def test_machine(self):
        with self.assertRaises(RuntimeError):
            ext4.compare_runs(self.fixture("base", self.rows), self.fixture("trial", self.rows, machine="q35"))


if __name__ == "__main__":
    unittest.main()
