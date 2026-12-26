"""Exercise host-only Alpine preparation using previously authenticated inputs."""

import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools/alpine"))
import prepare_base as base
import fixtures
sys.path.insert(0, str(Path(__file__).resolve().parent))
from fixture_arches import selected


class GuestBase(unittest.TestCase):
    def test_network_input_preflight(self):
        # The preparation command must propagate offline mode and remove
        # the generated mirror and its private key even on a partial failure.
        with tempfile.TemporaryDirectory() as tmp, patch.object(fixtures, "DEFAULT", Path(tmp)):
            for arch in selected():
                for offline in (True, False):
                    with self.subTest(arch=arch, offline=offline), patch.object(fixtures, "run") as run:
                        def stage(script, mode, target, output, *options):
                            self.assertEqual((script, mode, target),
                                             ("tests/alpine/network/fixture.py", "prepare", arch))
                            self.assertEqual(options, ("--offline",) if offline else ())
                            self.assertEqual(output.parent.parent, Path(tmp))
                            output.mkdir()
                            (output/"server.key").touch()
                            if offline:
                                raise subprocess.CalledProcessError(1, "fixture")
                        run.side_effect = stage
                        if offline:
                            with self.assertRaises(subprocess.CalledProcessError):
                                fixtures.prepare_network(arch, True)
                        else:
                            fixtures.prepare_network(arch, False)
                        run.assert_called_once()
                        self.assertEqual(list(Path(tmp).iterdir()), [])

    def test_modified_input_is_rejected(self):
        with tempfile.TemporaryDirectory() as temp:
            cache = Path(temp)
            dest = cache / "stage"
            dest.mkdir()
            (cache / "APKINDEX.tar.gz").write_bytes(b"bad")
            with self.assertRaisesRegex(ValueError, "SHA-256"):
                base.artifact(cache, dest, "APKINDEX.tar.gz", "", "0" * 64, True)

    def test_offline_system(self):
        cache = base.DEFAULT / "packages"
        arches = selected()
        if not (cache / base.HOST).exists():
            if "GLENDA_TEST_ARCHES" in os.environ:
                self.fail("missing cached host apk for the requested matrix")
            self.skipTest("prepare Alpine first to cache the signed packages")
        for arch in arches:
            with self.subTest(arch=arch), tempfile.TemporaryDirectory(dir=base.DEFAULT) as temp:
                fixture = Path(temp)
                shutil.copytree(base.DEFAULT / arch / "source", fixture / "source")
                disk = base.prepare(arch, fixture, cache, True)
                self.assertEqual(disk.stat().st_mode & 0o777, 0o400)
                disk.chmod(0o600)
                with self.assertRaisesRegex(ValueError, "private read-only"):
                    base.audit(arch, fixture, cache, fixture)
                disk.chmod(0o400)
                evidence = fixture / "system"
                manifest = json.loads((evidence / "manifest.json").read_text())
                self.assertEqual(base.sha(disk), manifest["initial_sha256"])
                verified = base.audit(arch, fixture, cache, fixture)
                self.assertEqual(verified["official_files"], manifest["official_files"])
                files, links, configured = base.official_paths(arch)
                self.assertEqual(verified["official_files"].keys(), files | links.keys() | configured.keys())
                for path in ("/bin/sh", "/sbin/init", "/sbin/getty", "/bin/login"):
                    self.assertEqual(verified["official_files"][path]["target_sha256"],
                                     verified["official_files"]["/bin/busybox"]["sha256"])
                self.assertEqual(manifest["guest"], "untested")
                self.assertFalse({"file", "openssl"} & manifest["packages"].keys())
                with self.assertRaisesRegex(ValueError, "exist"):
                    base.prepare(arch, fixture, cache, True)

                def debug(cmd):
                    return base.run("debugfs", "-R", cmd, disk, stderr=subprocess.PIPE)

                def read(name):
                    return debug("cat /" + name)

                # Compare distribution files directly with the signed APKs.
                for package in (evidence / "main" / arch).glob("*.apk"):
                    with tarfile.open(package) as tar:
                        for item in tar:
                            if item.isfile() and (item.name.startswith("etc/init.d/") or
                                                 item.name in {"bin/busybox", "sbin/openrc",
                                                               "sbin/rc-service"}):
                                self.assertEqual(read(item.name), tar.extractfile(item).read(), item.name)
                for level, services in base.LEVELS.items():
                    for service in services:
                        stat = debug(f"stat /etc/runlevels/{level}/{service}").decode()
                        self.assertIn(f'Fast link dest: "/etc/init.d/{service}"', stat)
                for name, digest in manifest["config_sha256"].items():
                    self.assertEqual(hashlib.sha256(read("etc/" + name)).hexdigest(), digest)
                inittab = read("etc/inittab").decode().splitlines()
                self.assertEqual([s for s in inittab if "::respawn:" in s], [base.SERIAL])
                self.assertEqual([s.split()[-1] for s in inittab if "/sbin/openrc " in s],
                                 ["sysinit", "boot", "default", "shutdown"])
                creds = evidence / "credentials.json"
                self.assertEqual(creds.stat().st_mode & 0o777, 0o600)
                passwords = json.loads(creds.read_text())
                self.assertEqual(set(passwords), {"root", "glenda"})
                self.assertEqual(len(set(passwords.values())), 2)
                shadow = dict(line.split(":")[:2] for line in read("etc/shadow").decode().splitlines())
                for user, password in passwords.items():
                    result = base.run("openssl", "passwd", "-6", "-salt",
                                      shadow[user].split("$")[2], "-stdin", input=password.encode())
                    self.assertTrue(result.decode().strip() == shadow[user])


if __name__ == "__main__":
    unittest.main()
