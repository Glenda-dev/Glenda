"""Host-only checks for the private SSH trial. No live VM or real APKs."""
from hashlib import sha256
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools/alpine"))
import ssh_session as session
import try_glenda


class PackageTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.base = Path(tmp.name)
        self.source = self.base / "source"
        self.output = self.base / "output"
        self.arch = "riscv64"
        self.entries = {}
        for name in (*session.PACKAGES, "unrelated"):
            relative = f"main/{self.arch}/{name}-1.0-r0.apk"
            path = self.source / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(name.encode())
            self.entries[name] = dict(path=relative, sha256=sha256(name.encode()).hexdigest(),
                                      version="1.0-r0", private="ignored")
        self.manifest = self.source / self.arch / "manifest.json"
        self.manifest.parent.mkdir()
        self.save()

    def save(self):
        self.manifest.write_text(json.dumps(dict(arch=self.arch, packages=self.entries)))

    def test_only_selected_inventory(self):
        session.include_packages(self.source, self.output, self.arch)
        dest = self.output / self.arch / "manifest.json"
        self.assertNotIn("private", dest.read_text())
        selected = dict(session.offline_inputs(self.output, self.arch))
        self.assertEqual(len(selected), 4)
        self.assertEqual(set(self.output.rglob("*.apk")), set(selected.values()))
        self.assertEqual(set(json.loads(dest.read_text())["packages"]), set(session.PACKAGES))
        next(iter(selected.values())).write_bytes(b"corrupt")
        with self.assertRaisesRegex(RuntimeError, "wrong cached package"):
            session.offline_inputs(self.output, self.arch)

    def test_paths_and_versions(self):
        entry = self.entries["dropbear"]
        path = self.source / entry["path"]
        alternate = path.with_suffix(".copy")
        path.rename(alternate)
        path.symlink_to(alternate)
        with self.assertRaisesRegex(RuntimeError, "package path"):
            session.offline_inputs(self.source, self.arch)
        entry["version"] = "1.0-r0;extra"
        self.save()
        with self.assertRaisesRegex(RuntimeError, "version"):
            session.offline_inputs(self.source, self.arch)

    def test_unavailable_modes(self):
        with patch.object(try_glenda, "BASE", self.base), patch.object(session.sp, "Popen") as start:
            with self.assertRaisesRegex(RuntimeError, "without --ssh-mirror"):
                try_glenda.launch(self.arch, False, ssh_command="true")
            with self.assertRaisesRegex(RuntimeError, "--check"):
                try_glenda.launch(self.arch, True, ssh=True)
            start.assert_not_called()


class SessionTests(unittest.TestCase):
    def test_command_is_one_remote_argument(self):
        client = session.Client(None, ["ssh", "root@127.0.0.1"])
        text = "-oProxyCommand=false; exit 23"
        with patch.object(session, "foreground", return_value=23) as run:
            self.assertEqual(client.execute(text), 23)
            run.assert_called_once_with(None, ["ssh", "-T", "--", "root@127.0.0.1", text])

    def test_key_generation_failure_cleans_directory(self):
        forward = session.Forward()
        with patch.object(session.sp, "run", side_effect=subprocess.CalledProcessError(1, "ssh-keygen")):
            with self.assertRaises(subprocess.CalledProcessError):
                with forward:
                    self.fail("failed key generation must not yield a client")
        self.assertFalse(forward.directory.exists())

    def test_signature_failure_blocks_install_and_connection(self):
        with patch.object(session, "stage_packages"), patch.object(session, "Forward") as forward, \
             patch.object(session.sp, "Popen"), patch.object(session, "Bootstrap") as console:
            guest = console.return_value
            guest.command.side_effect = RuntimeError("signature")
            with self.assertRaisesRegex(RuntimeError, "signature"):
                session.trial("aarch64", None, None, [], "true")
            guest.command.assert_called_once_with("apk verify /root/offline/*.apk")
            forward.return_value.__enter__.return_value.connect.assert_not_called()


if __name__ == "__main__":
    unittest.main()
