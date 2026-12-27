"""Negative checks for guest dependency staging, independent of a network or VM."""
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch
import hashlib
import shutil

sys.path.insert(0, str(Path(__file__).resolve().parents[2]/"tools/selfhost"))
import verify_inputs as checks
import inputs


class LinuxAdapters(unittest.TestCase):
    def test_linux_product_ignores_other_personalities(self):
        result = inputs.guest_packages(inputs.ROOT, checks.FOUR_ARCHES)
        self.assertEqual(result, inputs.guest_packages(inputs.ROOT, checks.ARCHES))
        self.assertEqual(len(set(result)), 22)
        self.assertIn("./services/executive/execution", result)
        self.assertIn("./services/persona/linux/guest", result)
        self.assertNotIn("./services/executive/execution/guest", result)
        self.assertNotIn("./services/virtualization/chimera/guest", result)

    def test_mixed_products_are_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root/"config").mkdir()
            for arch in checks.FOUR_ARCHES:
                name = f"config/{arch}-alpine.toml"
                text = (inputs.ROOT/name).read_text()
                if arch == "loongarch64":
                    text = text.replace('event = "kernel"', 'chimera = "kernel"')
                (root/name).write_text(text)
            with self.assertRaisesRegex(ValueError, "sets differ"):
                inputs.guest_packages(root, checks.FOUR_ARCHES)


class Dependencies(unittest.TestCase):
    revision = "a"*40

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)
        self.source = self.work/"src"
        locks, builds = {}, {}
        for name in checks.LOCKS:
            path = self.source/name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(name.encode())
            locks[name] = checks.digest(path)
        self.file = self.work/"vendor/lib.rs"
        self.inventory = self.work/"files.jsonl"
        with self.inventory.open("w") as stream:
            for name in [*checks.STAGE0, "vendor/lib.rs"]:
                path = self.work/name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(name.encode())
                path.chmod(0o644)
                digest = checks.digest(path)
                if name in checks.STAGE0:
                    builds[checks.STAGE0[name]] = {"sha256":digest}
                print(json.dumps(dict(path=name, sha256=digest, bytes=len(name), mode="0o644")), file=stream)
        self.manifest = self.work/"manifest.json"
        self.manifest.write_text(json.dumps(dict(format="glenda-selfhost-2", commit=self.revision,
            locks=locks, llgo=dict(builds=builds), files_sha256=checks.digest(self.inventory))))
        self.expected = checks.digest(self.manifest)

    def verify(self):
        return checks.validate(self.work, self.revision, self.source, self.expected)

    def test_valid(self):
        self.assertEqual(self.verify(), (self.expected, 4))

    def test_four_targets_require_explicit_matching_inventory(self):
        with self.assertRaisesRegex(ValueError, "revision"):
            checks.validate(self.work, self.revision, four_targets=True)
        meta = json.loads(self.manifest.read_bytes())
        meta["format"] = "glenda-selfhost-3"
        name = "bootstrap/loongarch64/llgo"
        llgo = self.work/name
        llgo.parent.mkdir()
        llgo.write_bytes(name.encode())
        llgo.chmod(0o755)
        with self.inventory.open("a") as stream:
            print(json.dumps(dict(path=name, sha256=checks.digest(llgo), bytes=len(name), mode="0o755")), file=stream)
        meta["files_sha256"] = checks.digest(self.inventory)
        builds = meta["llgo"]["builds"]
        builds["loongarch64"] = {"sha256": checks.digest(llgo)}
        for arch, target in checks.FOUR_ARCHES.items():
            builds[arch].update(goarch=target, goos="linux", cgo_enabled=False)
        sources = {arch: dict(version="1.100.1-r0", lock_sha256="a"*64) for arch in builds}
        meta["rust"] = {"rust_src": sources}

        def validate():
            self.manifest.write_text(json.dumps(meta))
            return checks.validate(self.work, self.revision, self.source, four_targets=True)

        self.assertEqual(validate()[1], 5)
        with self.assertRaisesRegex(ValueError, "revision"):
            checks.validate(self.work, self.revision)
        builds["loongarch64"]["goarch"] = "amd64"
        with self.assertRaisesRegex(ValueError, "LLGo target"):
            validate()
        builds["loongarch64"]["goarch"] = "loong64"
        sources["loongarch64"]["lock_sha256"] = "b"*64
        with self.assertRaisesRegex(ValueError, "rust-src"):
            validate()
        del builds["loongarch64"]
        with self.assertRaisesRegex(ValueError, "stage0"):
            validate()
        meta["format"] = "glenda-selfhost-2"
        self.manifest.write_text(json.dumps(meta))
        with self.assertRaisesRegex(ValueError, "compiler inventory"):
            checks.validate(self.work, self.revision)

    def test_legacy_stopped_volume(self):
        import evidence as ev

        script = b"old guest script"
        script_hash = hashlib.sha256(script).hexdigest()
        rec = dict(commit=self.revision)
        disk = self.work/"dummy"
        def source(commit, name):
            self.assertEqual(commit, self.revision)
            return script if name.endswith("guest-build.sh") else (self.source/name).read_bytes()
        def read(volume, name):
            self.assertEqual(volume, disk)
            return script if name.endswith("guest-build.sh") else (self.work/Path(name).name).read_bytes()
        def dump(args, cwd, **kwargs):
            name = args[2].split()[1].split("/")[-1]
            self.assertIn(name, ("vendor", "bootstrap"))
            self.assertEqual(args, ["debugfs", "-R", f"rdump /opt/work/{name} .", disk])
            shutil.copytree(self.work/name, cwd/name)
        with patch.object(ev, "LEGACY_SCRIPT", script_hash), patch.object(ev, "committed", source), \
             patch.object(ev, "disk_cat", read), patch.object(ev.sp, "run", dump):
            proof = ev.input_proof(rec, b"", disk, self.expected, 4)
            self.assertEqual(proof, dict(guest_script_sha256=script_hash, guest_verified_inputs=False,
                                         stopped_inputs_rechecked=True))
            with self.assertRaisesRegex(ValueError, "manifest digest mismatch"):
                ev.input_proof(rec, b"", disk, "b"*64, 4)
            self.file.write_bytes(b"!" + self.file.read_bytes()[1:])
            with self.assertRaisesRegex(ValueError, "changed input"):
                ev.input_proof(rec, b"", disk, self.expected, 4)

    def test_changed_files(self):
        for path in (self.file, self.manifest, self.inventory, self.source/"go.sum"):
            with self.subTest(path=path):
                saved = path.read_bytes()
                path.write_bytes(b"!" + saved[1:])
                with self.assertRaises(ValueError):
                    self.verify()
                path.write_bytes(saved)

    def test_extra_and_missing(self):
        extra = self.work/"vendor/extra"
        extra.touch()
        with self.assertRaisesRegex(ValueError, "unlisted"):
            self.verify()
        extra.unlink()
        self.file.unlink()
        with self.assertRaisesRegex(ValueError, "missing"):
            self.verify()

    def test_mode_and_alias(self):
        self.file.chmod(0o755)
        with self.assertRaisesRegex(ValueError, "changed input"):
            self.verify()
        self.file.unlink()
        self.file.symlink_to(self.manifest)
        with self.assertRaisesRegex(ValueError, "changed input"):
            self.verify()


if __name__ == "__main__":
    unittest.main()
