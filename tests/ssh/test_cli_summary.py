"""Synthetic SSH audit records. Never open private volumes or launch guests."""
import json
from pathlib import Path
import tempfile
import unittest

import cli_summary as audit


class SummaryTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        self.arch = "aarch64"

    def cli(self, mode, **overrides):
        directory = self.root / mode / "dropbear" / self.arch
        directory.mkdir(parents=True, exist_ok=True)
        record = dict(arch=self.arch, server="dropbear", version="2026.95-r0", package="dropbear",
                      source="c"*64, image="a"*64, manifest="b"*64, offline=True, enosys=[],
                      port=54321, bind="127.0.0.1", status="fail")
        if mode != "hangup":
            record.update(status="pass", remote_exit=37, fsck=0, cleanup=dict.fromkeys(audit.CLEANUP, True))
        (directory / "report.json").write_text(json.dumps(record | overrides))
        (self.root / f"{mode}-dropbear-{self.arch}.log").write_text(
            f"{self.arch} dropbear 2026.95-r0 {audit.MODES[mode]}\n")
        return audit.cli_case(self.root, self.arch, "dropbear", mode, "a"*64, "b"*64, "c"*64)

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

    def stage(self):
        d = self.root / self.arch
        d.mkdir()
        (self.root / f"{self.arch}.log").write_text("".join(f"{self.arch} {m}\n" for m in audit.MESSAGES))
        (d / "stage.log").write_text("gpgv: Good signature\ndropbear=2026.95-r0\naarch64 4 GiB staged fsck passed\n")
        checks = {}
        for n, phase in enumerate(audit.PHASES):
            p = d / (phase + ".fsck")
            p.write_text(f"""e2fsck 1.47.4 (6-Mar-2025)
Pass 1: Checking inodes, blocks, and sizes
Pass 2: Checking directory structure
Pass 3: Checking directory connectivity
Pass 4: Checking reference counts
Pass 5: Checking group summary information
alp-aarch64: {920+n}/262144 files (0.4% non-contiguous), 93000/1048576 blocks
""")
            checks[phase] = audit.digest(p)
        rec = dict(arch=self.arch, image="a"*64, memory_mib=12288, disk_bytes=4 << 30,
                   bytes=65537, persisted="c"*64, snapshot="d"*64, command_exit=37,
                   shell_exit=23, interrupted_exit=130, replacement_exit=255, refused_exit=255,
                   fsck=5, fsck_sha256=checks)
        path = d / "report.json"
        path.write_text(json.dumps(rec))
        return path, rec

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
