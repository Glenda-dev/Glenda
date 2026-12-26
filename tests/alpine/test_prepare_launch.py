"""Isolated ext4 tests for the trial launcher. No guest or bundle required."""
from contextlib import redirect_stderr
from io import StringIO
from pathlib import Path
import os
import shutil
import subprocess as sp
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[2]/"tools/alpine"))
from prepare_launch import debug, prepare, replace


@unittest.skipUnless(all(map(shutil.which, ("debugfs", "e2fsck", "mkfs.ext4", "openssl"))),
                     "e2fsprogs and openssl required")
class LaunchTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        folder = Path(temp.name)
        self.disk = folder / "root.ext4"
        self.password = folder / "login.password"
        (folder/"root/etc").mkdir(parents=True)
        (folder/"root/etc/shadow").write_bytes(b"root:*:1:2:3::::\nglenda:!:1:2:3::::\n")
        sp.run(["mkfs.ext4", "-q", "-d", folder/"root", self.disk, "16M"],
               check=True, capture_output=True)
        self.disk.chmod(0o600)

    def test_login(self):
        with redirect_stderr(StringIO()) as output:
            prepare(self.disk)
        self.assertEqual(self.password.stat().st_mode, 0o100600)
        self.assertIn(str(self.password), output.getvalue())
        self.assertIn("poweroff", output.getvalue())
        self.assertFalse(self.password.read_text().strip() in output.getvalue())
        self.assertEqual(debug(self.disk, "cat /etc/glenda.boot"), b"init\n")
        shadow = debug(self.disk, "cat /etc/shadow")
        self.assertTrue(shadow.startswith(b"root:$6$") and shadow.endswith(b":1:2:3::::\nglenda:!:1:2:3::::\n"))
        self.assertIn(b"0640", debug(self.disk, "stat /etc/shadow"))

    def test_replaces_shell_selector(self):
        replace(self.disk, "/etc/glenda.boot", b"shell\n", "644", 0, exists=False)
        with redirect_stderr(StringIO()):
            prepare(self.disk)
        self.assertEqual(debug(self.disk, "cat /etc/glenda.boot"), b"init\n")

    def test_reject_unsafe_disk(self):
        self.disk.chmod(0o400)
        with self.assertRaises(RuntimeError):
            prepare(self.disk)
        self.disk.chmod(0o600)
        os.link(self.disk, self.disk.with_suffix(".copy"))
        with self.assertRaises(RuntimeError):
            prepare(self.disk)
        self.assertFalse(self.password.exists())


if __name__ == "__main__":
    unittest.main()
