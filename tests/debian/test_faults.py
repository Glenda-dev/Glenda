"""Offline fault evidence checks, without QEMU."""
import importlib.util
import os
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("debian_faults", Path(__file__).with_name("faults.py"))
f = importlib.util.module_from_spec(spec)
spec.loader.exec_module(f)


class FaultTests(unittest.TestCase):
    def test_reconstruct_private_delta(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            base, disk = folder/"base", folder/"layer"
            data = os.urandom(f.CHUNK)
            base.write_bytes(data + bytes(f.CHUNK))
            disk.write_bytes(data + b"x"*f.CHUNK)
            disk.chmod(0o600)
            opts = SimpleNamespace(disk=base, replay=False, case="journal")
            expected = f.snapshot(opts, disk, folder, "interrupted")
            disk.write_bytes(b"bad")
            opts.replay = True
            with patch.object(f.c,"check_fs") as fsck:
                self.assertEqual(f.snapshot(opts, disk, folder, "interrupted"), expected)
                fsck.assert_not_called()
            self.assertEqual(base.read_bytes(), data + bytes(f.CHUNK))
            delta = folder/"interrupted.delta"
            with delta.open("ab") as stream:
                stream.write(b"extra")
            with self.assertRaisesRegex(RuntimeError, "trailer"):
                f.snapshot(opts, disk, folder, "interrupted")

    def test_reboot_requirements(self):
        info = dict(fixture=dict(version="2.10-5"))
        for case in f.CASES:
            names = [row[0] for row in f.reboot(case,"token",info,"digest")]
            self.assertEqual(names[-2:], ["audit", "sync"])
            self.assertEqual("configure" in names, case == "install")
            self.assertEqual("absent" in names, case in ("blocks","inodes"))
            self.assertEqual("unchanged" in names, case != "install")
            self.assertEqual("replay" in names, case == "journal")

    def test_pause_cannot_match_echo(self):
        self.assertNotIn("TRIAL_PAUSED", f.trial("install","token"))


if __name__ == "__main__":
    unittest.main()
