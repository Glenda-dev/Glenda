"""Verify selection and replay of three- and four-architecture app batches."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import integration as app


class Matrices(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        image = self.root / "glenda.img"
        image.write_bytes(b"test image")
        self.sha = app.digest(image)

    def add(self, arch):
        for group in (*app.GROUPS, "openssh", "abi"):
            (self.root / group / arch).mkdir(parents=True)
        (self.root / "openssh" / arch / "syscalls.tsv").write_text("ssh " + arch)
        abi = self.root / "abi" / arch
        (abi / "boot").mkdir()
        (abi / "boot/serial.log").write_text("abi " + arch)
        tests = {"sigio": "Unix stream SIGIO passed"}
        if arch == "aarch64":
            tests["counter"] = "ARM64 EL0 virtual counter only"
        for name in tests:
            (abi / name).write_text(name)
        (abi / "report.json").write_text(json.dumps({n: app.digest(abi / n) for n in tests}))
        (abi / "boot/commands.jsonl").write_text("\n".join(
            json.dumps(dict(command="/" + n, exit=0, output=msg)) for n, msg in tests.items()))

    def replay(self, arches, four):
        def web(directory, seen):
            return dict(arch=directory.name, image=self.sha, versions=dict.fromkeys(
                app.GROUPS[directory.parent.name]), node_mode="jitless")

        summary = dict(image_sha256=self.sha, runs={a: {} for a in arches})
        with patch.object(app.subprocess, "check_output", return_value=json.dumps(summary)) as ssh, \
                patch.object(app, "summarize", side_effect=web):
            report = app.replay(self.root, self.root, "e"*40, loongarch64=four)
            self.assertEqual("--loongarch64" in ssh.call_args.args[0], four)
            self.assertEqual(set(report["runs"]), set(arches))
            self.assertTrue(all(len(row["workloads"]) == 2 for row in report["runs"].values()))

    def test_select_exact_batch(self):
        three = ("aarch64", "riscv64", "x86_64")
        four = (*three, "loongarch64")
        for arch in three:
            self.add(arch)
        self.replay(three, False)
        with self.assertRaises(RuntimeError):
            self.replay(three, True)
        self.add("loongarch64")
        self.replay(four, True)
        with self.assertRaises(RuntimeError):
            self.replay(three, False)
        with self.assertRaises(RuntimeError):
            self.replay(three, True)
        (self.root / "abi/loongarch64/boot/serial.log").write_text("abi aarch64")
        with self.assertRaises(RuntimeError):
            self.replay(four, True)


if __name__ == "__main__":
    unittest.main()
