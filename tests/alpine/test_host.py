"""Offline integration checks against downloaded release materials."""

import json
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tests/guestbase"))
from fixture_arches import selected

ARCHES = selected()
TOOL = ROOT / "tools/alpine/rootfs.py"
EVIDENCE = Path(__file__).with_name("evidence.py")
DATA = ROOT / "target/alpine"


class HostPreparation(unittest.TestCase):
    def invoke(self, *args, status=0):
        result = subprocess.run([sys.executable, *args], capture_output=True, text=True, input="")
        self.assertEqual(result.returncode, status, result.stderr)
        return result.stdout + result.stderr

    def test_offline_rebuild_and_write_isolation(self):
        for arch in ARCHES:
            with self.subTest(arch=arch), tempfile.TemporaryDirectory(dir=DATA) as tmp:
                fixture = Path(tmp) / arch
                args = [TOOL, arch, "--output", fixture]
                self.invoke(*args, "--offline", DATA / arch / "source")
                base, disk = fixture / "base.ext4", fixture / "run.ext4"
                self.assertFalse(base.samefile(disk))
                self.assertEqual(base.stat().st_mode & 0o222, 0)
                with disk.open("r+b") as writable:
                    writable.write(b"modified")
                self.assertIn("File exists", self.invoke(*args, "--clone", disk, status=1))
                with disk.open("rb") as stream:
                    self.assertEqual(stream.read(8), b"modified")
                self.invoke(*args, "--clone", fixture / "another.ext4")
                base.chmod(0o600)
                with base.open("r+b") as writable:
                    writable.write(b"modified")
                self.assertIn("modified baseline", self.invoke(*args, "--clone", fixture / "bad", status=1))
                self.assertFalse((fixture / "bad").exists())

    def test_corrupt_or_missing_input_never_published(self):
        for suffix in (".gz", ".sha256", ".asc", "ncopa.asc", "missing"):
            with self.subTest(suffix=suffix), tempfile.TemporaryDirectory(dir=DATA) as tmp:
                source = Path(tmp) / "source"
                fixture = Path(tmp) / "fixture"
                shutil.copytree(DATA / ARCHES[0] / "source", source)
                if suffix == "missing":
                    (source / "ncopa.asc").unlink()
                else:
                    path = next(source.glob("*.gz.asc" if suffix == ".asc" else "*" + suffix))
                    path.chmod(0o600)
                    with path.open("r+b") as stream:
                        stream.write(b"invalid")
                self.invoke(TOOL, ARCHES[0], "--offline", source, "--output", fixture, status=1)
                self.assertFalse(fixture.exists())

    def test_no_guest_credit_for_empty_or_tampered_evidence(self):
        with tempfile.TemporaryDirectory(dir=DATA) as tmp:
            root = DATA / ARCHES[-1]
            disk = Path(tmp) / "disk"
            self.invoke(TOOL, ARCHES[-1], "--clone", disk)
            bundle = Path(tmp) / "bundle"
            args = [root, disk, TOOL, EVIDENCE, bundle]
            self.invoke(EVIDENCE, "collect", *args, "--environment", "glenda-qemu",
                        "--machine", "test", "--drivers", "test", "--revision", "test")
            review = [EVIDENCE, "review", *args]
            self.assertIn("A1 untested", self.invoke(*review, status=6))
            path = bundle / "review.json"
            report = json.loads(path.read_text())
            report["stages"]["A1"].update(state="observed", exit=0)
            report["stages"]["N2"].update(state="blocked")
            path.write_text(json.dumps(report))
            result = self.invoke(*review, status=6)
            self.assertIn("A1 missing sh_pid1", result)
            self.assertIn("N2 blocked", result)
            (bundle / "serial.log").write_text("PASS")
            self.assertIn("serial log changed", self.invoke(*review, status=6))


if __name__ == "__main__":
    unittest.main()
