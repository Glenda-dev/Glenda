"""Offline tests for signed-index input handling."""
from argparse import Namespace
import hashlib
import json
import lzma
from pathlib import Path
import subprocess as sp
import tempfile
import unittest
from unittest.mock import patch

import prepare
import guest
import replay


class Inputs(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.path = Path(directory.name) / "test"
        self.args = Namespace(offline=True)

    def test_testing_isolated(self):
        self.args.dest = self.path
        cache = self.path / "cache/forky"
        cache.mkdir(parents=True)
        data = b"index"
        index = cache / "loong64.xz"
        index.write_bytes(data)
        release = cache / "InRelease"
        text = ("header\nOrigin: Debian\nCodename: forky\nSuite: testing\nArchitectures: loong64\n"
                "Valid-Until: Thu, 01 Jan 1970 00:00:00 UTC\nSHA256:\n"
                f" {hashlib.sha256(data).hexdigest()} 5 main/binary-loong64/Packages.xz\n")
        release.write_text(text)
        self.assertEqual(prepare.cache_for(self.path, "arm64"), self.path / "cache")
        with patch.object(prepare.sp, "run", side_effect=lambda *a, **kw: Namespace(
                stdout=release.read_text(), stderr="[GNUPG:] VALIDSIG A0 data")):
            path, meta = prepare.index(self.args, "loong64")
            self.assertEqual((path, meta["suite"], meta["version"]), (index, "forky", "forky/sid"))
            for a, b in (("testing", "unstable"), ("forky", "trixie"), ("loong64", "arm64")):
                release.write_text(text.replace(a, b))
                with self.assertRaises(ValueError):
                    prepare.index(self.args, "loong64")
            release.write_text(text)
            self.args.offline = False
            with self.assertRaisesRegex(ValueError, "expired"):
                prepare.index(self.args, "loong64")
            self.args.offline = True
            index.write_bytes(b"wrong")
            with self.assertRaisesRegex(ValueError, "digest"):
                prepare.index(self.args, "loong64")

    def test_guest_memory_and_recovery_flag(self):
        for size, ram in [(512, 3072), (1024, 4096), (2048, 8192), (4096, 8192)]:
            self.assertEqual(guest.memory("x86_64", size), ram)
        self.assertEqual(guest.memory("aarch64", 4096), 10240)
        with self.assertRaises(KeyError):
            guest.memory("riscv64", 768)
        for feature in (0x40, 0x44):
            self.path.write_bytes(bytes(1120) + feature.to_bytes(4, "little"))
            self.assertEqual(guest.needs_recovery(self.path), feature == 0x44)

    def test_replay_rejects_bad_status_and_missing_shutdown(self):
        folder = self.path.parent
        (folder/"vm").mkdir()
        inputs = []
        raw = b""
        steps = guest.commands(False) + [(None, "unlink /usr/sbin/policy-rc.d"), (None, "sync")]
        for index, (name, command) in enumerate(steps):
            tag = f"G_{index:010x}"
            data = command + r"; printf '\n%s=%s\n' " + tag + ' "$?"\n'
            inputs.append(dict(offset=len(raw), data=data))
            raw += f"\n{tag}=0\n".encode()
            if name:
                (folder/(name+".status")).write_text("0\n")
        inputs.append(dict(offset=len(raw), data="exit 0\n"))
        (folder/"vm/input.json").write_text(json.dumps(inputs))
        raw += b"GLENDA:FLUSH status=0\nGLENDA:ENVIRONMENT_REAPED\n"
        replay.check_commands(folder, raw, False)
        with self.assertRaises(RuntimeError):
            replay.check_commands(folder, raw, False, clean=True)
        with self.assertRaises(RuntimeError):
            replay.check_commands(folder, raw.replace(b"G_0000000003=0", b"G_0000000003=1"), False)
        with self.assertRaises(RuntimeError):
            replay.check_commands(folder, raw.split(b"GLENDA:ENVIRONMENT")[0], False)

    def test_ssh_cleanup_preserves_unexpected_entries(self):
        root = self.path
        root.mkdir()
        ssh = root/".ssh"
        cmd = guest.SSH_CLEANUP.replace("/root", "test")
        def run(command):
            return sp.run(["sh", "-c", command], cwd=root.parent, capture_output=True).returncode
        self.assertEqual(run(cmd), 0)
        ssh.symlink_to("missing")
        self.assertNotEqual(run(cmd), 0)
        self.assertTrue(ssh.is_symlink())
        ssh.unlink()
        ssh.touch()
        self.assertNotEqual(run(cmd), 0)
        self.assertTrue(ssh.is_file())
        ssh.unlink()
        ssh.mkdir()
        self.assertNotEqual(run(cmd.replace("stat -c %u test/.ssh", "echo 1")), 0)
        (ssh/"fixture").touch()
        owner = cmd.replace("stat -c %u test/.ssh", "echo 0")
        self.assertNotEqual(run(owner), 0)
        self.assertTrue((ssh/"fixture").exists())
        (ssh/"fixture").unlink()
        self.assertEqual(run(owner), 0)
        self.assertFalse(ssh.exists())

    def test_offline_rechecks_size_digest_and_source(self):
        self.path.write_bytes(b"pkg")
        digest = hashlib.sha256(b"pkg").hexdigest()
        prepare.fetch(self.args, "pool/main/x", self.path, digest, 3)
        for source, expected, size in [
            ("../x", digest, 3), ("/x", digest, 3), ("pool/main/x", digest, 2),
            ("pool/main/x", "0" * 64, 3),
        ]:
            with self.assertRaises(ValueError):
                prepare.fetch(self.args, source, self.path, expected, size)
        self.path.unlink()
        with self.assertRaises(ValueError):
            prepare.fetch(self.args, "pool/main/x", self.path, digest, 3)

    @patch.object(prepare, "TOOLS", ["base"])
    def test_dependency_closure(self):
        def row(name, extra=""):
            return f"Package: {name}\nArchitecture: amd64\n{extra}\n"
        source = (row("base", "Depends: missing | virtual, libc:any (>= 2)\n") +
                  row("impl", "Provides: virtual\n") + row("libc", "Pre-Depends: base\n") +
                  row("fixed", "Essential: yes\n") + row("unused"))
        self.path.write_bytes(lzma.compress(source.encode()))
        self.assertEqual(set(prepare.closure(self.path, "amd64")), {"base", "impl", "libc", "fixed"})
        for invalid in [source + row("base"), source.replace("Provides: virtual", "Provides: other"),
                        source.replace("amd64", "arm64")]:
            self.path.write_bytes(lzma.compress(invalid.encode()))
            with self.assertRaises(ValueError):
                prepare.closure(self.path, "amd64")


if __name__ == "__main__":
    unittest.main()
