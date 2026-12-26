"""Test the release gates with fake files and a local gh recorder."""
from hashlib import sha256
import json
import os
from pathlib import Path
import struct
import subprocess as sp
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools/ci"))
import package


class ImageTests(unittest.TestCase):
    def test_universal_efi_machines(self):
        self.assertEqual(package.MACHINES, {
            "aarch64": 0xAA64, "loongarch64": 0x6264, "riscv64": 0x5064, "x86_64": 0x8664,
        })

    def test_efi_machine_and_subsystem(self):
        data = bytearray(256)
        data[:2] = b"MZ"
        struct.pack_into("<I", data, 60, 96)
        for machine in package.MACHINES.values():
            struct.pack_into("<4sH", data, 96, b"PE\0\0", machine)
            struct.pack_into("<H", data, 120, 0x20B)
            struct.pack_into("<H", data, 188, 10)
            package.check_loader(data, machine)
            with self.assertRaises(RuntimeError):
                package.check_loader(data, machine + 1)
            data[188] = 11
            with self.assertRaises(RuntimeError):
                package.check_loader(data, machine)

    def test_revision_must_identify_one_commit(self):
        with self.assertRaisesRegex(RuntimeError, "full Git commit"):
            package.package(None, None, "next")


class PublicationTests(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.stage = Path(work.name)
        self.revision = "a" * 40
        for f in package.ASSETS:
            (self.stage / f).write_text(f)
        self.manifest = self.stage / "manifest.json"
        self.manifest.write_text(json.dumps(dict(format="glenda-kernel-image-1", revision=self.revision,
                                                 slices={name: {} for name in package.MACHINES})))
        self.calls = self.stage / "calls"
        gh = self.stage / "gh"
        gh.write_text("""#!/bin/sh
case "$1" in
  api) echo "${EXISTING-}"; exit "${API_EXIT-0}" ;;
  release) printf '%s\\n' "$@" >calls ;;
  *) exit 42 ;;
esac
""")
        gh.chmod(0o755)
        self.env = dict(PATH=str(self.stage) + os.pathsep + os.environ["PATH"],
                        GITHUB_REPOSITORY="test/glenda", GITHUB_SHA=self.revision, GITHUB_REF="refs/heads/next")
        self.seal()

    def seal(self):
        sums = self.stage / "SHA256SUMS"
        sums.write_text("".join(f"{sha256((self.stage / f).read_bytes()).hexdigest()}  {f}\n"
                                for f in package.ASSETS))
        self.env.update(SUMS_SHA256=sha256(sums.read_bytes()).hexdigest())

    def invoke(self, success=False, **env):
        result = sp.run(["bash", ROOT / "tools/ci/publish.sh", self.stage], env={**self.env, **env},
                        capture_output=True, text=True)
        self.assertEqual(result.returncode == 0, success, result.stderr)
        self.assertEqual(self.calls.is_file(), success)

    def test_only_allowlisted_assets_and_exact_target(self):
        (self.stage / "private.ext4").touch()
        self.invoke(success=True)
        args = self.calls.read_text().splitlines()
        self.assertEqual(args[:3], ["release", "create", "glenda-" + self.revision])
        self.assertEqual(args[args.index("--target") + 1], self.revision)
        self.assertEqual(args[-5:], [*package.ASSETS, "SHA256SUMS"])
        self.assertNotIn("private.ext4", args)

    def test_tag_collision_and_api_failure(self):
        self.invoke(EXISTING="refs/tags/glenda-" + self.revision)
        self.invoke(API_EXIT="1")

    def test_disallow_tag_or_empty_branch(self):
        self.invoke(GITHUB_REF="refs/heads/")
        self.invoke(GITHUB_REF="refs/tags/next")

    def test_wrong_architectures(self):
        data = json.loads(self.manifest.read_text())
        del data["slices"]["loongarch64"]
        for names in (data["slices"], {**data["slices"], "other": {}}):
            self.manifest.write_text(json.dumps({**data, "slices": names}))
            self.seal()
            self.invoke()

    def test_wrong_revision(self):
        self.invoke(GITHUB_SHA="b" * 40)
        self.invoke(GITHUB_SHA="next")

    def test_changed_checksum_or_payload(self):
        self.invoke(SUMS_SHA256="0" * 64)
        (self.stage / "glenda.img.zst").write_bytes(b"changed")
        self.invoke()

    def test_missing_or_symlink(self):
        original = self.manifest.rename(self.stage / "copy")
        self.invoke()
        self.manifest.symlink_to(original)
        self.invoke()


if __name__ == "__main__":
    unittest.main()
