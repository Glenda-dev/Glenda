"""Host selector invariants. Guest evidence comes only from network runners."""

import errno
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools/alpine"))
import volumes


class VolumeTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(dir=volumes.TARGET)
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        isolated = patch.object(volumes, "TARGET", self.root)
        isolated.start()
        self.addCleanup(isolated.stop)
        self.base = self.root / "alpine/aarch64/system.ext4"
        self.base.parent.mkdir(parents=True)
        subprocess.run(["mkfs.ext4", "-q", self.base, "8M"], check=True, stdout=subprocess.PIPE)
        self.base.chmod(0o400)
        self.directory = volumes.new_directory(self.root / "install")
        self.disk = self.directory / "trial.ext4"
        self.sha = volumes.digest(self.base)
        volumes.clone(self.base, self.disk, self.sha)
        self.disk.chmod(0o600)
        self.layer = dict(source=self.sha, initial_sha256=self.sha, arch="aarch64", network="N1")
        (self.directory / "trial.ext4.json").write_text(json.dumps(self.layer))

    def volume(self):
        return volumes.Volume(self.directory, "aarch64", self.disk, self.layer)

    def assert_original(self):
        record = volumes.selected(self.directory, "aarch64", self.sha)
        self.assertEqual(record["volume"], "original.ext4")
        self.assertEqual(record["sha256"], self.sha)
        self.assertEqual(volumes.digest(self.base), self.sha)

    def test_owned_unique_trial(self):
        with self.assertRaises(FileExistsError):
            volumes.new_directory(self.directory)
        with self.assertRaises(ValueError):
            volumes.new_directory(self.root / "../outside")
        (self.root / "alias").symlink_to(self.directory)
        with self.assertRaises(ValueError):
            volumes.new_directory(self.root / "alias/subdir")
        os.link(self.disk, self.root / "alias.ext4")
        with self.assertRaises(ValueError):
            self.volume()

    def test_failed_install_is_not_rewritten(self):
        with self.assertRaises(KeyboardInterrupt):
            with self.volume():
                self.disk.write_bytes(b"partial installation")
                raise KeyboardInterrupt
        self.assertEqual(self.disk.read_bytes(), b"partial installation")
        self.assertEqual(self.disk.stat().st_mode & 0o777, 0o400)
        self.assert_original()

    def test_incomplete_proof_closes_trial(self):
        with self.volume() as volume:
            with self.assertRaises(KeyError):
                volume.publish({}, "", "")
            with self.assertRaises(ValueError):
                volume.publish({}, "", "")
        self.assert_original()

    def test_modified_layer_record(self):
        with self.assertRaises(ValueError):
            with self.volume() as volume:
                volume.metadata.write_text("{}")
                volume.publish({}, "", "")
        self.assert_original()

    def test_quarantine_cannot_be_published(self):
        quarantine = self.directory / "quarantine.ext4"
        self.disk.rename(quarantine)
        (self.directory / "trial.ext4.json").rename(self.directory / "quarantine.ext4.json")
        self.disk = quarantine
        with self.assertRaisesRegex(ValueError, "not an install candidate"):
            with self.volume() as volume:
                volume.publish({}, "", "")
        self.assert_original()

    def test_invalid_selector_has_no_fallback(self):
        with self.volume() as volume:
            volume.reject()
            volume.active.write_text(json.dumps(dict(volume="../trial.ext4", arch="aarch64",
                                                     source=self.sha, sha256=self.sha)))
            with self.assertRaises(ValueError):
                volume.checkout()
            self.assertFalse((self.directory / "checkout.ext4").exists())

    def test_changed_base(self):
        with self.assertRaises(ValueError):
            with self.volume():
                self.base.chmod(0o600)
                self.base.write_bytes(b"changed")

    def test_replaced_candidate_does_not_chmod_target(self):
        with self.assertRaises(ValueError):
            with self.volume():
                self.disk.unlink()
                self.disk.symlink_to(self.base)
        self.assert_original()

    def test_uncommitted_selector_is_ignored(self):
        with self.volume() as volume:
            with patch("os.replace", side_effect=OSError(errno.ENOSPC, "full")):
                with self.assertRaises(OSError):
                    volume._commit(self.disk, self.sha)
            self.assertTrue((self.directory / "active.pending").exists())
            self.assert_original()

    def test_host_stop_before_replace(self):
        with self.volume() as volume:
            pid = os.fork()
            if pid == 0:
                with patch("os.replace", side_effect=lambda *_: os._exit(37)):
                    volume._commit(self.disk, self.sha)
                os._exit(1)
            self.assertEqual(os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1]), 37)
            self.assert_original()

    def test_checkout_is_private_and_tampering_detected(self):
        with self.volume() as volume:
            checkout = volume.checkout()
            checkout.write_bytes(b"boot changes")
            self.assert_original()
            with self.assertRaises(ValueError):
                volume.checkout()
        volume.original.chmod(0o600)
        volume.original.write_bytes(b"changed")
        volume.original.chmod(0o400)
        with self.assertRaises(ValueError):
            volume.selected()


if __name__ == "__main__":
    unittest.main()
