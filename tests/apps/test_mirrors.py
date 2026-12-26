"""Offline checks for the selected Alpine origin and its audit record."""
import os
import unittest
from unittest.mock import patch

import app_summary as audit
from app_summary import run
import mirrors


class MirrorTests(unittest.TestCase):
    def test_selection(self):
        with patch.dict(os.environ):
            os.environ.pop(mirrors.VARIABLE, None)
            self.assertEqual(mirrors.guest_repository(), "https://cdn.alpinelinux.org/v3.25/main")
            self.assertEqual(mirrors.download_url(mirrors.PREFIX + "main"), mirrors.PREFIX + "main")
            for name, host in (("tuna", "mirrors.tuna.tsinghua.edu.cn"),
                               ("ustc", "mirrors.ustc.edu.cn"), ("nju", "mirrors.nju.edu.cn")):
                os.environ[mirrors.VARIABLE] = name
                expected = f"https://{host}/alpine/v3.25/main"
                self.assertEqual(mirrors.guest_repository(), expected)
                self.assertEqual(mirrors.download_url(mirrors.PREFIX + "main"), expected)

    def test_reject_unknown_sources(self):
        for name in ("", "http://example.invalid", "tuna; echo bad", "official/../nju"):
            with patch.dict(os.environ, {mirrors.VARIABLE: name}), self.assertRaises(ValueError):
                mirrors.guest_repository()
        with self.assertRaises(ValueError):
            mirrors.download_url("https://alpinelinux.org/keys/ncopa.asc")

    def test_index(self):
        result = "\nOK: 30 distinct packages available"
        for name in ("official", "tuna", "ustc", "nju"):
            repo = mirrors.guest_repository(name)
            index = f"{repo}/aarch64/APKINDEX.tar.gz"
            line = index if name == "official" else f"v3.25.1-1-gabcd [{repo}]"
            with patch.object(run, "REPO", repo):
                run.require_index(line + result, "aarch64")
                for output in (line, line.replace(repo, "...") + result,
                               line.replace(repo, "https://example.invalid/main") + result,
                               line + "\n" + index.replace("aarch64", "x86_64") + result,
                               line + "\nhttps://example.invalid/main" + result):
                    with self.assertRaises(RuntimeError):
                        run.require_index(output, "aarch64")

    def test_report_bound_to_selected_repository(self):
        apps = dict.fromkeys(run.APPS, "pass")
        report = dict(arch="aarch64", image="image", versions=dict.fromkeys(run.APPS, "1.0-r0"),
                      status="pass", enosys={"install": {}, "reboot": {}}, install=apps, reboot=apps,
                      elf={}, initial="a"*64, source="b"*64, index="c"*64, database="d"*64,
                      install_disk="e"*64, reboot_disk="f"*64)
        tuna = dict(report, repository=mirrors.guest_repository("tuna"))
        for name, valid, invalid in (("official", report, tuna), ("tuna", tuna, report),
                                     ("tuna", tuna, dict(report, repository=mirrors.guest_repository("nju")))):
            with patch.object(run, "REPO", mirrors.guest_repository(name)):
                audit.check_report(valid, "aarch64", "image")
                with self.assertRaisesRegex(RuntimeError, "repository"):
                    audit.check_report(invalid, "aarch64", "image")


if __name__ == "__main__":
    unittest.main()
