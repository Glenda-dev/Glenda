"""Host-only tests of the private trial driver. No real credentials or guests."""
import hashlib
import io
import json
import os
from pathlib import Path
import subprocess as sp
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True
import trial


class TrialTests(unittest.TestCase):
    def test_release_platforms(self):
        for arches in (trial.ARCHES, (*trial.ARCHES, "loongarch64")):
            self.assertEqual(trial.architectures(dict.fromkeys(reversed(arches))), arches)
        for bad in ([], {}, dict.fromkeys(trial.ARCHES[:2]),
                    dict.fromkeys((*trial.ARCHES, "unknown"))):
            with self.assertRaisesRegex(RuntimeError, "architectures"):
                trial.architectures(bad)

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.work = self.root / "work"
        self.work.mkdir()

    def archive(self, link=False):
        buf = io.BytesIO()
        with tarfile.open(fileobj=buf, mode="w") as tar:
            folder = tarfile.TarInfo("glenda")
            folder.type = tarfile.DIRTYPE
            tar.addfile(folder)
            for name, data in [("a.ext4", b"original"), ("SHA256SUMS", (
                    hashlib.sha256(b"original").hexdigest() + "  a.ext4\n").encode())]:
                item = tarfile.TarInfo("glenda/" + name)
                item.size = len(data)
                tar.addfile(item, io.BytesIO(data))
            if link:
                item = tarfile.TarInfo("glenda/link")
                item.type = tarfile.SYMTYPE
                item.linkname = "../other"
                tar.addfile(item)
        archive = self.root / "test.tar.zst"
        archive.write_bytes(sp.check_output(["zstd", "-qc"], input=buf.getvalue()))
        return archive

    def test_digest_before_extraction(self):
        archive = self.archive()
        with patch.object(trial.sp, "run") as run, self.assertRaisesRegex(RuntimeError, "archive checksum"):
            trial.unpack(archive, "0" * 64, self.work)
        run.assert_not_called()
        self.assertFalse((self.work / "unpacked").exists())

    def test_unpacked_private_copy(self):
        archive = self.archive()
        before = trial.digest(archive)
        root = trial.unpack(archive, before, self.work)
        disk = root / "a.ext4"
        with self.assertRaisesRegex(RuntimeError, "bundle checksum"), trial.flipped(disk, 1):
            trial.verify(root)
        self.assertEqual(disk.stat().st_mode & 0o777, 0o400)
        trial.verify(root)
        self.assertEqual(trial.digest(archive), before)
        (root / "extra").touch()
        with self.assertRaisesRegex(RuntimeError, "bundle checksum"):
            trial.verify(root)

    def test_link_rejected(self):
        archive = self.archive(link=True)
        with self.assertRaisesRegex(RuntimeError, "tar entry"):
            trial.unpack(archive, trial.digest(archive), self.work)

    def test_binary_streams(self):
        def fake(args, option, cmd, data):
            self.assertEqual(option, "--ssh-command")
            self.assertEqual(len(data), 65537)
            marker = cmd.split("printf ")[1].split()[0].encode()
            return sp.CompletedProcess(args, 37, b"riscv64\n" + data, marker)

        with patch.object(trial, "run", fake):
            trial.streams([], "riscv64")
            with self.assertRaisesRegex(RuntimeError, "streams"):
                trial.streams([], "aarch64")

    def test_temporary_file_leak_is_detected_and_removed(self):
        with patch.object(trial, "reap"), self.assertRaisesRegex(RuntimeError, "temporary files leaked"):
            with trial.invocation(self.work, "riscv64", "synthetic"):
                (Path(os.environ["TMPDIR"]) / "unexpected").touch()
        self.assertEqual(list(self.work.iterdir()), [])

    def test_serial_markers_and_shutdown(self):
        script = r"""
import re
print('/ # ', end='', flush=True)
for _ in range(2):
    line = input()
    if 'uname' in line:
        token = re.search('echo ([a-f0-9]{32})', line)[1]
        print('aarch64\n3.25.1\n1\n' + token)
    print(re.search('G_[a-f0-9]+', line)[0] + '=0\n/ # ', end='', flush=True)
assert input() == 'exit 0'
print('GLENDA:FLUSH status=0\nGLENDA:ENVIRONMENT_REAPED')
"""
        trial.serial([sys.executable, "-c", script], "aarch64", "3.25.1")

    def test_negative_cases_restore_inputs(self):
        arch = "aarch64"
        disk = self.work / "glenda.img"
        disk.write_bytes(bytes(1024))
        manifest = self.work / "ssh" / arch / "manifest.json"
        manifest.parent.mkdir(parents=True)
        apk = self.work / "ssh" / "main" / arch / "dropbear-1.apk"
        apk.parent.mkdir(parents=True)
        apk.write_bytes(bytes(512))
        entry = dict(version="1", path="main/aarch64/dropbear-1.apk", sha256=trial.digest(apk))
        manifest.write_text(json.dumps(dict(arch=arch, packages=dict(dropbear=entry))))
        initial = [trial.digest(p) for p in (disk, apk, manifest)]

        def fake(args, option, *rest):
            if option == "--check":
                self.assertNotEqual(trial.digest(disk), initial[0])
                reason = b"changed universal disk"
            else:
                self.assertNotEqual(trial.digest(apk), initial[1])
                recorded = json.loads(manifest.read_bytes())["packages"]["dropbear"]["sha256"]
                reason = (b"guest command failed: apk" if recorded == trial.digest(apk)
                          else b"wrong cached package")
            return sp.CompletedProcess(args, 1, b"", b"Cannot launch Glenda: " + reason + b"\n")

        with patch.object(trial, "run", fake), patch.object(trial, "reap"):
            trial.negatives(self.work, self.root, [], arch)
        self.assertEqual([trial.digest(p) for p in (disk, apk, manifest)], initial)
        with self.assertRaises(RuntimeError):
            trial.rejected(sp.CompletedProcess([], 1, b"UNEXPECTED", b"Cannot launch Glenda: bad\n"), b"bad")

    def test_subreaper_after_timeout(self):
        # Isolate the subreaper from the test runner and any unrelated children.
        script = """
import ctypes, os, subprocess as sp, sys, trial
assert ctypes.CDLL(None).prctl(36, 1, 0, 0, 0) == 0
cmd = "import subprocess as sp,time; sp.Popen(['sleep','30'], start_new_session=True); time.sleep(30)"
try:
    sp.run([sys.executable, '-c', cmd], timeout=.5, start_new_session=True)
except sp.TimeoutExpired:
    pass
assert trial.children()
try:
    trial.reap()
except RuntimeError as e:
    assert 'descendants' in str(e)
else:
    raise AssertionError()
assert not trial.children()
"""
        sp.run([sys.executable, "-B", "-c", script], check=True,
               cwd=Path(__file__).resolve().parent, timeout=15)

    def test_failure_sanitized_and_clean(self):
        archive = self.archive()
        out = self.root / "report"
        result = sp.run([sys.executable, "-B", trial.__file__, archive, "--sha256",
                         trial.digest(archive), "--output", out], capture_output=True, timeout=20,
                        env=dict(os.environ, TMPDIR=str(self.work)))
        self.assertEqual((result.returncode, result.stdout), (1, b""))
        self.assertNotIn(str(self.root).encode(), result.stderr)
        self.assertFalse(out.exists())
        self.assertEqual(list(self.work.iterdir()), [])


if __name__ == "__main__":
    unittest.main()
