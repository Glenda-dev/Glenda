"""Exercise the public Debian projection with synthetic evidence only."""
from contextlib import redirect_stdout
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import subprocess as sp

import summary as s


class Summary(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.release = self.root/"InRelease"
        self.release.write_bytes(b"fixture")
        digest = s.check.digest(self.release)
        self.info = dict(arch="aarch64", release_sha256=digest, index_sha256="e"*64,
                         signers=["A"*40], version="13.8", packages={"libc6": "2.41-1"},
                         fixture={"sha256": "b"*64})
        self.live = dict(url=s.check.inrelease("aarch64"), sha256=digest)
        self.report = dict(image="1"*64, manifest="2"*64, source="3"*64, initial="4"*64,
                           phases={"A": {"inrelease": self.live}, "B": {}},
                           token="secret-sentinel", port=49371, extra="/private/fixture")
        self.path = self.root/"report.json"
        self.path.write_text(json.dumps(self.report))
        self.pin = s.check.digest(self.path)
        self.identity = (self.report["image"], self.report["manifest"])

    def test_pins_and_coverage(self):
        rows = [(arch, self.root, pin) for arch, pin in s.PINS.items()]
        self.assertEqual(set(s.select(rows)), set(s.check.ARCH))
        for bad in (rows[:-1], rows + rows[:1], rows[:-1] + [("other", self.root, "0"*64)],
                    rows[:-1] + [(rows[-1][0], self.root, "bad")]):
            with self.assertRaises(RuntimeError):
                s.select(bad)

    def review(self):
        return s.reviewed("aarch64", self.root, self.pin, self.root/"system.ext4", self.root, self.identity)

    def test_report_identity(self):
        self.identity = ("5"*64, "2"*64)
        with self.assertRaisesRegex(RuntimeError, "different image"):
            self.review()
        self.path.write_bytes(self.path.read_bytes()+b" ")
        with self.assertRaisesRegex(RuntimeError, "private report"):
            self.review()

    def test_native_replay_failure_is_fatal(self):
        with patch.object(s.check, "validate", return_value=self.info), \
             patch.object(s.check, "replay", side_effect=RuntimeError("bad transcript")):
            with self.assertRaisesRegex(RuntimeError, "bad transcript"):
                self.review()

    def test_never_publish_native_output_or_unknown_fields(self):
        (self.root/"initial.fsck").touch()
        captured = io.StringIO()

        def replay(args, info, folder):
            self.assertTrue(args.live and not args.legacy and not args.shell_only)
            print(json.dumps(self.report))

        with redirect_stdout(captured), patch.object(s.check, "validate", return_value=self.info), \
             patch.object(s.check, "replay", side_effect=replay), patch.object(s.sp, "check_output"), \
             patch.object(s.check, "verify_fs"), patch.object(s, "measurements", return_value=("2.41", 7)), \
             patch.object(s, "verify_release", return_value={}), patch.object(s, "phase_summary", return_value={}):
            public = json.dumps(self.review())
        self.assertEqual(captured.getvalue(), "")
        for bad in ("secret-sentinel", "/private/", "49371", "port\"", "token", str(self.root)):
            self.assertNotIn(bad, public)

    def test_signature_index_and_download(self):
        signed = sp.CompletedProcess([], 0, "Origin: Debian\nCodename: trixie\nVersion: 13.8\n " +
                                     "e"*64+" 1 main/binary-arm64/Packages.xz\n",
                                     "[GNUPG:] VALIDSIG "+"A"*40+" 1\n")
        with patch.object(s.sp, "run", return_value=signed):
            self.assertEqual(s.verify_release(self.release, self.info, self.live, 7)["bytes"], 7)
            for key, value in (("index_sha256", "d"*64), ("signers", []), ("version", "13.9")):
                with self.assertRaises(RuntimeError):
                    s.verify_release(self.release, self.info | {key: value}, self.live, 7)
            with self.assertRaises(RuntimeError):
                s.verify_release(self.release, self.info, self.live, 8)
            with self.assertRaises(RuntimeError):
                s.verify_release(self.release, self.info, self.live | {"sha256": "1"*64}, 7)
        with patch.object(s.sp, "run", side_effect=sp.CalledProcessError(1, "gpgv")):
            with self.assertRaises(sp.CalledProcessError):
                s.verify_release(self.release, self.info, self.live, 7)

    def test_reject_missing_and_foreign_phase_fields(self):
        for checks in ({"flush": "pass"}, {"flush": "pass", "glibc": "failed"},
                       {"flush": "pass", "glibc": "pass", "private": "pass"}):
            with self.assertRaisesRegex(RuntimeError, "incomplete"):
                s.phase_summary(self.root, "A", [("glibc",)], {"checks": checks})


if __name__ == "__main__":
    unittest.main()
