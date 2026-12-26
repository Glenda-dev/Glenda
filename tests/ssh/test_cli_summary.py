"""Synthetic SSH audit records. Never open private volumes or launch guests."""
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import cli_summary as audit


class SummaryTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.arch = "aarch64"

    def cli(self, mode, server="dropbear", **overrides):
        directory = self.root / mode / server / self.arch
        directory.mkdir(parents=True, exist_ok=True)
        package, version = audit.SERVERS[server]
        record = dict(arch=self.arch, server=server, version=version, package=package,
                      source="c"*64, image="a"*64, manifest="b"*64, offline=server == "dropbear", enosys=[],
                      port=54321, bind="127.0.0.1", status="fail")
        if mode != "hangup":
            record.update(status="pass", remote_exit=37 if mode == "binary" else 23, fsck=0,
                          cleanup=dict.fromkeys(audit.CLEANUP, True))
        (directory / "report.json").write_text(json.dumps(record | overrides))
        (self.root / f"{mode}-{server}-{self.arch}.log").write_text(
            f"{self.arch} {server} {version} {audit.MODES[mode]}\n")
        return audit.cli_case(self.root, self.arch, server, mode, "a"*64, "b"*64, "c"*64)

    def test_online_repository(self):
        tuna = "https://mirrors.tuna.tsinghua.edu.cn/alpine/v3.25/main"
        with patch.dict(os.environ, GLENDA_ALPINE_MIRROR="tuna"):
            for mode in audit.MODES:
                self.assertEqual(self.cli(mode, "openssh", repository=tuna)["repository"], tuna)
                self.assertNotIn("repository", self.cli(mode))
                for fields in ({}, dict(repository=None), dict(repository=audit.guest_repository("nju"))):
                    with self.assertRaises(ValueError):
                        self.cli(mode, "openssh", **fields)
                with self.assertRaises(ValueError):
                    self.cli(mode, "dropbear", repository=tuna)
        with patch.dict(os.environ, GLENDA_ALPINE_MIRROR="official"):
            self.assertNotIn("repository", self.cli("binary", "openssh"))
            with self.assertRaises(ValueError):
                self.cli("binary", "openssh", repository=tuna)
        with patch.dict(os.environ, GLENDA_ALPINE_MIRROR="other"):
            with self.assertRaises(ValueError):
                self.cli("binary", "openssh")

    def test_hangup_failure_only(self):
        result = self.cli("hangup")
        self.assertEqual(result["status"], "fail")
        self.assertNotIn("remote_exit", result)
        for fields in (dict(status="pass"), dict(remote_exit=130), dict(fsck=0), dict(cleanup={})):
            with self.assertRaises(ValueError):
                self.cli("hangup", **fields)

    def test_cli_identity_privacy_and_types(self):
        result = self.cli("binary")
        self.assertEqual(result["remote_exit"], 37)
        self.assertNotRegex(json.dumps(result), "port\"|54321|127[.]0[.]0[.]1|/|ssh-ed25519")
        for fields in (dict(image="d"*64), dict(manifest="e"*64), dict(offline=1), dict(remote_exit=23),
                       dict(fsck=False), dict(cleanup={}), dict(extra="private"), dict(enosys=[1])):
            with self.assertRaises(ValueError):
                self.cli("binary", **fields)

    def large(self):
        return audit.large_case(self.root, self.arch, "a"*64, 4)

    def stage(self, size=4):
        d = self.root / self.arch
        d.mkdir()
        (self.root / f"{self.arch}.log").write_text("".join(f"{self.arch} {m}\n" for m in audit.MESSAGES))
        (d / "stage.log").write_text(f"gpgv: Good signature\ndropbear=2026.95-r0\n{self.arch} {size} GiB staged fsck passed\n")
        checks = {}
        for n, phase in enumerate(audit.PHASES):
            p = d / (phase + ".fsck")
            p.write_text(f"""e2fsck 1.47.4 (6-Mar-2025)
Pass 1: Checking inodes, blocks, and sizes
Pass 2: Checking directory structure
Pass 3: Checking directory connectivity
Pass 4: Checking reference counts
Pass 5: Checking group summary information
alp-{self.arch}: {920+n}/{size*65536} files (0.4% non-contiguous), 93000/{size*262144} blocks
""")
            checks[phase] = audit.digest(p)
        rec = dict(arch=self.arch, image="a"*64, memory_mib=(4+2*size)*1024, disk_bytes=size << 30,
                   bytes=65537, persisted=f"{size:064x}", snapshot=f"{size+1:064x}", command_exit=37,
                   shell_exit=23, interrupted_exit=130, replacement_exit=255, refused_exit=255,
                   fsck=5, fsck_sha256=checks)
        path = d / "report.json"
        path.write_text(json.dumps(rec))
        return path, rec

    def test_size_selection(self):
        self.assertEqual(audit.volume_sizes(), dict.fromkeys(audit.ARCHES, 4))
        self.assertEqual(audit.volume_sizes(6), dict.fromkeys(audit.ARCHES, 6))
        specs = ["aarch64=4", "riscv64=6", "x86_64=8"]
        for invalid in ([], specs[:-1], specs * 2, ["x86_64=8", *specs[1:]],
                        ["arm64=4", *specs[1:]], ["aarch64=5", *specs[1:]], ["aarch64", *specs[1:]]):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                audit.volume_sizes(sizes=invalid)
        with self.assertRaises(ValueError):
            audit.volume_sizes(4, specs)

    def test_mixed_volume_matrix(self):
        cli = self.root / "cli"
        self.root = self.root / "large"
        self.root.mkdir()
        for arch, size in zip(audit.ARCHES, (4, 6, 8)):
            self.arch = arch
            self.stage(size)
            for mode in audit.MODES:
                for server in audit.SERVERS:
                    (cli / mode / server / arch).mkdir(parents=True)
                    (cli / f"{mode}-{server}-{arch}.log").touch()
        # Exercise the real large_case and matrix checks without reading a system volume.
        with patch.object(audit, "digest", return_value="a"*64), patch.object(audit, "cli_case", return_value={}):
            args = (cli, self.root, self.root, "b"*40)
            result = audit.summary(*args, sizes=["x86_64=8", "aarch64=4", "riscv64=6"])
            self.assertEqual({a: r["large"]["disk_bytes"] >> 30 for a, r in result["runs"].items()},
                             {"aarch64": 4, "riscv64": 6, "x86_64": 8})
            with self.assertRaisesRegex(ValueError, "staging"):
                audit.summary(*args, sizes=["aarch64=4", "riscv64=8", "x86_64=6"])
            with self.assertRaisesRegex(ValueError, "staging"):
                audit.summary(*args)

    def test_fsck_bound_and_no_fallback(self):
        path, rec = self.stage()
        self.assertTrue(self.large()["fsck_hashes_in_original_report"])
        checks = rec.pop("fsck_sha256")
        for change in ({}, dict(fsck_sha256=None), dict(fsck_sha256=checks | {"refuse": checks["persist"]}),
                       dict(fsck_sha256=checks | {"extra": "0"*64})):
            path.write_text(json.dumps(rec | change))
            with self.assertRaises(ValueError):
                self.large()

    def test_rehashed_fsck_error(self):
        path, rec = self.stage()
        p = path.parent / "persist.fsck"
        p.write_text(p.read_text() + "WARNING: errors remain\n")
        rec["fsck_sha256"]["persist"] = audit.digest(p)
        path.write_text(json.dumps(rec))
        with self.assertRaises(ValueError):
            self.large()

    def test_refusal_and_driver_logs(self):
        path, rec = self.stage()
        for change in (dict(refused_exit=0), dict(interrupted_exit=0), dict(replacement_exit=0), dict(bytes=0)):
            path.write_text(json.dumps(rec | change))
            with self.assertRaises(ValueError):
                self.large()
        path.write_text(json.dumps(rec))
        (self.root / "aarch64.log").write_text("passed\n")
        with self.assertRaises(ValueError):
            self.large()


if __name__ == "__main__":
    unittest.main()
