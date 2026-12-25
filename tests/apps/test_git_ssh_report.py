"""Replay the sanitized evidence format without launching a VM or using keys."""
from hashlib import sha256
import json
from pathlib import Path
import tempfile
import unittest

from git_ssh_report import merge


class GitSSHReport(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.folder = Path(temporary.name)
        self.ref = json.loads(Path(__file__).with_name("git_ssh_results.json").read_bytes())
        self.rows = {}
        for arch, run in self.ref["runs"].items():
            shared = {k: self.ref[k] for k in ("image", "binary_sha256", "manifest", "first", "tip")}
            self.rows[arch] = dict(run, arch=arch, **self.ref["per_arch"], **shared)

    def replay(self, **changes):
        for arch, row in self.rows.items():
            if arch == "aarch64":
                row = row | changes
            (self.folder / f"{arch}.json").write_text(json.dumps(row))
        return merge(self.folder)

    def test_summary_omits_other_fields(self):
        self.assertEqual(self.replay(private_log="local only"), self.ref)

    def test_rejects_mixed_or_incomplete_runs(self):
        for update in (
                dict(image=sha256(b"different").hexdigest()),
                dict(arch="x86_64"), dict(boots=1), dict(fetches=True), dict(cleanup=1),
                dict(first=self.ref["tip"]), dict(layers=self.rows["riscv64"]["layers"]),
                dict(wrong_host_rejected=0), dict(ssh_exit=[37, 0]), dict(packages={})):
            with self.subTest(update=update), self.assertRaises(RuntimeError):
                self.replay(**update)


if __name__ == "__main__":
    unittest.main()
