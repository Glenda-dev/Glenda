"""Exercise Linux volume staging without an Alpine cache or a disk image."""
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2]/"tools/selfhost"))
import packages
import volume


class LinuxPackages(unittest.TestCase):
    def test_profiles(self):
        for arch in packages.TARGETS:
            with self.subTest(arch=arch):
                full = packages.tool_names(arch)
                linux = packages.tool_names(arch, linux=True)
                self.assertEqual(full, packages.TOOLS + (["rust-uefi"] if arch in ("aarch64", "x86_64") else []))
                self.assertLess(set(linux), set(full))
                self.assertEqual(len(set(linux)), len(linux))
                self.assertFalse(set(linux) & {"rust", "cargo", "rust-src", "rust-uefi", "go", "cmake"})
                self.assertTrue({"llvm", "clang23", "lld23", "build-base", "bash", "git", "python3",
                                 "xz", "gzip", "dropbear", "bc", "flex", "bison"} <= set(linux))

    def test_ssh_only(self):
        self.assertEqual(set(packages.BUILD_ARCHES), {"x86_64", "aarch64", "riscv64"})
        arch = "loongarch64"
        root = self.repo
        index = root/"main"/arch/packages.INDEX
        index.parent.mkdir(parents=True)
        index.write_bytes(b"index")
        names = ("dropbear", "dropbear-openrc", "skalibs-libs", "utmps-libs")
        rows = [dict(P=name, V="1", A=arch, S="10", I="20") for name in (*names, "rust")]
        paths = "".join(str(index.parent/(name+"-1.apk"))+"\n" for name in names)
        with patch.object(packages, "verify", return_value=b"") as verify, \
                patch.object(packages, "records", return_value=rows), \
                patch.object(packages, "run", return_value=paths.encode()) as solve:
            info, _ = packages.resolve(root, arch, ["apk"], True, ssh_only=True)
            verify.assert_called_once_with(["apk", "-X", index.parent.parent], [index])
            self.assertNotIn("--recursive", solve.call_args.args)
            self.assertEqual(set(info["packages"]), set(names))
            self.assertEqual(info["download_bytes"], 40)
        with self.assertRaisesRegex(ValueError, "refusing to replace"):
            packages.prepare(root, self.arch, [], packages.argparse.Namespace(ssh_only=True))

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.repo = Path(temp.name)
        self.dest = self.repo/"out"
        self.arch = "riscv64"
        full = packages.tool_names(self.arch)
        meta = self.repo/self.arch
        meta.mkdir()
        (meta/"packages.txt").write_text("".join(f"{name}=1\n" for name in full))
        indexes = {}
        for source in packages.REPOS:
            index = self.repo/source/self.arch/packages.INDEX
            index.parent.mkdir(parents=True)
            index.write_bytes(source.encode())
            indexes[str(index.relative_to(self.repo))] = packages.sha(index)
        rows = {}
        for name in full + ["dependency"]:
            path = self.repo/"main"/self.arch/(name+"-1.apk")
            path.write_bytes(name.encode())
            rows[name] = dict(path=str(path.relative_to(self.repo)), version="1", sha256=packages.sha(path))
        saved = dict(arch=self.arch, tools=full, indexes=indexes, native_apk_sha256="host", packages=rows)
        (meta/"manifest.json").write_text(json.dumps(saved))
        self.selected = {name: dict(path=rows[name]["path"], version="1")
                         for name in packages.LINUX_TOOLS + ["dependency"]}
        self.info = dict(saved, tools=packages.LINUX_TOOLS, packages=self.selected)

    def stage(self):
        with patch.object(volume, "resolve", return_value=(self.info, b"")) as solve, \
                patch.object(volume, "verify") as verify:
            volume.mirror(self.repo, self.arch, self.dest, ["apk"], linux=True)
            solve.assert_called_once_with(self.repo, self.arch, ["apk"], True, linux=True)
            verify.assert_called_once_with(["apk"], [self.repo/r["path"] for r in self.selected.values()])

    def test_only_selected_packages_and_original_indexes(self):
        self.stage()
        self.assertEqual((self.dest/"packages.txt").read_text().splitlines(),
                         [name+"=1" for name in packages.LINUX_TOOLS])
        self.assertEqual({str(p.relative_to(self.dest)) for p in self.dest.rglob("*.apk")},
                         {r["path"] for r in self.selected.values()})
        for path, digest in self.info["indexes"].items():
            self.assertEqual(packages.sha(self.dest/path), digest)

    def test_altered_dependency_is_rejected_before_staging(self):
        (self.repo/self.selected["dependency"]["path"]).write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "package digest mismatch"):
            self.stage()
        self.assertFalse(self.dest.exists())


if __name__ == "__main__":
    unittest.main()
