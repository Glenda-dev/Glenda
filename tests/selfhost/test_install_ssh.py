"""Offline tests. No QEMU or retained work volumes are needed."""
import argparse
import json
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import install_ssh as app


class Replay(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def test_revision(self):
        self.assertEqual(app.revision("a"*40), "a"*40)
        for invalid in ("a"*7, "A"*40, "f"*40+"\n", "g"*40, "f"*41):
            with self.assertRaises(argparse.ArgumentTypeError):
                app.revision(invalid)

    def test_unique(self):
        path = self.root/"summary.json"
        path.write_text('{"resume":{"packages":1,"packages":0}}')
        with self.assertRaises(RuntimeError):
            app.read(path)

    def test_matrix(self):
        for a in app.evidence.ARCHES:
            for w in app.rebuild.BUILD_TOOLS:
                path = self.root/f"{a}-{w}"
                path.mkdir()
                path.with_suffix(".log").touch()
        self.assertEqual(len(app.matrix([self.root])), 6)
        with self.assertRaises(RuntimeError):
            app.matrix([self.root, self.root])
        path.rmdir()
        path.with_suffix(".log").unlink()
        with self.assertRaises(RuntimeError):
            app.matrix([self.root])

    def test_stage(self):
        stage = self.root/"stage.log"
        added = dict.fromkeys(app.packages.tool_names("aarch64", linux=True), "1.0-r1")
        stage.write_text("gpgv: Signature made today\ngpgv: fixture\ngpgv: Good signature from fixture\n"
                         f"aarch64 {len(added)+8} packages, 10 MiB compressed, 20 MiB installed\n"
                         + " ".join(f"{k}={v}" for k, v in added.items())
                         + "\naarch64 4 GiB staged fsck passed\n")
        tools = ["aarch64", "git version 1.0", "GNU Make 1.0"]
        app.check_stage(stage, "aarch64", "linux", added, tools)
        for wrong in ("GNU Make 2.0", "rustc 1.0", "GNU Make 1.0 extra"):
            with self.assertRaises(RuntimeError):
                app.check_stage(stage, "aarch64", "linux", added, tools[:2]+[wrong])
        added["git"] = "1.0-r2"
        with self.assertRaises(RuntimeError):
            app.check_stage(stage, "aarch64", "linux", added, tools)

    def test_replaced_ssh_log(self):
        builder = self.root/"builder"
        builder.mkdir()
        (builder/"console.log").write_bytes(b"")
        log = self.root/app.rebuild.SSH_LOG
        log.write_bytes(b"{}")
        identity = dict(arch="aarch64", workload="linux", memory_mib=12288, bootstrap_commit="b"*40)
        product = dict(image="a"*64)
        report = dict(arch="aarch64", workload="linux", resume=False, commit="b"*40,
                      bootstrap=product["image"], builder={}, apk_ssh_sha256=app.digest(log))
        (self.root/"report.json").write_text(json.dumps(report))
        log.write_bytes(b"{}\n")
        boot = (dict(command=[]), {}, [], b"")
        with patch.object(app.evidence, "boot", return_value=boot), patch.object(app, "check_launch"):
            with self.assertRaisesRegex(RuntimeError, "wrong installation report"):
                app.replay_boot(self.root, identity, product, self.root, "first", {})

    def test_pair(self):
        args = SimpleNamespace(memory_mib=12288, commit="b"*40, image=self.root)
        directory = self.root/"aarch64-linux"
        for phase in ("first", "resume"):
            (directory/phase).mkdir(parents=True)
        (directory/"stage.log").touch()
        driver = directory.with_suffix(".log")
        intro = "Booting builder aarch64\naarch64 linux "
        driver.write_text(intro+"installed 102\n"+intro+"same-volume restart passed\n")
        (directory/"summary.json").write_text(json.dumps(dict(
            arch="aarch64", workload="linux", memory_mib=12288, bootstrap_commit=args.commit,
            image="a"*64, first={}, resume={})))
        first = dict(serial="1", final_layer="2", after="3", apk_db="4", tools=["5"])
        resume = dict(serial="6", initial_layer="2", before="3", apk_db="4", tools=["5"])

        def run(root="disk", **changes):
            total = "OK: 100 MiB in 129 packages"
            boots = [(first, "disk", dict.fromkeys(range(102)), total),
                     (resume | changes, root, {}, total)]
            with patch.object(app, "replay_boot", side_effect=boots), patch.object(app, "check_stage"):
                return app.replay_pair(directory, "aarch64", "linux", args, dict(image="a"*64))

        self.assertEqual(run()["resume"], resume)
        for key in ("root", "before", "initial_layer", "apk_db", "tools"):
            with self.subTest(key=key), self.assertRaises(RuntimeError):
                run(**{key: "changed"})
        driver.write_text(driver.read_text()*2)
        with self.assertRaises(RuntimeError):
            run()


if __name__ == "__main__":
    unittest.main()
