"""Host-only tests using synthetic shell exchanges and no private evidence."""
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True
import app_summary as audit
from app_summary import run


class ReplayTests(unittest.TestCase):
    arch = "riscv64"

    def setUp(self):
        self.report = dict(versions=dict.fromkeys(run.APPS, "1.0-r0"), index="a"*64, database="b"*64)
        self.lines = []

        def record(guest, text, expected=None, timeout=90, status=0):
            out = expected or ""
            if text == run.APK + "update":
                if run.REPO == run.guest_repository("official"):
                    out = f"{run.REPO}/{self.arch}/APKINDEX.tar.gz"
                else:
                    out = f"v3.25.1-1-gabcd [{run.REPO}]"
                out += "\nOK: 30 distinct packages available"
            elif text.startswith("apk verify "):
                out = "/var/cache/apk/APKINDEX.1234.tar.gz: OK"
            elif text.startswith("sha256sum "):
                key = "database" if text.endswith(run.DB) else "index"
                out = self.report[key] + "  " + text.split()[1]
            elif text.startswith(run.APK + "add "):
                out = f"Installing {text.split()[-1]} (1.0-r0)\nOK: 1 package"
            elif text.startswith("apk info -e ") and status == 0:
                out = text.split()[-1]
            elif text.endswith(" fsck --full"):
                out = "Checking object directories: 100% (256/256), done."
            self.lines.append([text, status, out])
            return out

        with patch.object(run, "command", record):
            record(self, "uname -m", self.arch)
            record(self, "cat /etc/alpine-release", "3.25.1")
            record(self, "/usr/local/bin/probe net", "GLENDA:PROBE PASS net")
            observed = dict(versions={})
            run.install(self, run.APPS, observed)
            if "repository" in observed:
                self.report["repository"] = observed["repository"]
            record(self, "cat " + run.DATA, run.PAYLOAD)
            for name in run.APPS:
                run.exercise(self, name, True, self.report)
            run.checksum(self, run.DB)
            record(self, "sync")

    def capture(self):
        raw = f"GLENDA:ENTRY\npid=1 kind=2 path=/lib/ld-musl-{self.arch}.so.1 detail=\n/ # ".encode()
        inputs, rows = [], []
        for i, (cmd, rc, out) in enumerate(self.lines):
            tag = f"G_{i:010x}"
            data = cmd + r"; printf '\n%s=%s\n' " + tag + ' "$?"\n'
            inputs.append(dict(offset=len(raw), data=data))
            output = data + out + "\n\n" + tag + "="
            rows.append(dict(command=cmd, exit=rc, output=output))
            raw += (output + str(rc) + "\n/ # ").encode()
        inputs.append(dict(offset=len(raw), data="exit 0\n"))
        raw += b"exit 0\nGLENDA:FLUSH status=0\nGLENDA:ENVIRONMENT_REAPED\n"
        return raw, inputs, rows

    def replay(self):
        audit.Replay(self.arch, *self.capture()).replay(True, self.report)

    def test_extended_repository_evidence(self):
        repo = run.guest_repository("tuna")
        update = "apk --no-progress --repositories-file /root/main.repo update"
        report = dict(arch=self.arch, repository=repo)
        self.lines = [[f"echo {repo} >/root/main.repo", 0, ""],
                      [update, 1, "TLS: unspecified error"],
                      [update, 0, f"v3.25.1-1-gabcd [{repo}]\nOK: 30 distinct packages available"]]
        raw, inputs, rows = self.capture()
        with tempfile.TemporaryDirectory() as tmp, patch.object(run, "REPO", repo), \
                patch.object(run, "APK", update.removesuffix("update")):
            folder = Path(tmp)
            path = folder / "commands.jsonl"
            path.write_text("".join(json.dumps(row) + "\n" for row in rows))
            for serial in ((), (inputs, raw)):
                self.assertEqual(audit.repository_evidence(report, folder, *serial), {"repository": repo})
            with self.assertRaisesRegex(RuntimeError, "update mismatch"):
                audit.repository_evidence(report, folder, inputs, raw.replace(b"30 distinct", b"31 distinct"))
            with self.assertRaisesRegex(RuntimeError, "update mismatch"):
                audit.repository_evidence(report, folder, inputs, raw.replace(b"unspecified", b"other"))
            text = path.read_text()
            for failure in ("signature", "certificate", "permission denied", "no space", "other error"):
                with self.subTest(failure=failure), self.assertRaisesRegex(RuntimeError, "non-retryable"):
                    path.write_text(text.replace("TLS: unspecified error", failure))
                    audit.repository_evidence(report, folder)
            path.write_text(text)
            with patch.object(run, "REPO", run.guest_repository("official")):
                with self.assertRaisesRegex(RuntimeError, "repository command"):
                    audit.repository_evidence({}, folder)
            path.write_text(path.read_text().replace(repo, run.guest_repository("nju")))
            with self.assertRaisesRegex(RuntimeError, "repository command"):
                audit.repository_evidence(report, folder)
            path.unlink()
            with patch.object(run, "REPO", run.guest_repository("official")):
                self.assertEqual(audit.repository_evidence({}, folder), {})

    def test_install(self):
        self.replay()

    def test_changed_command_even_with_matching_echo(self):
        self.lines[0][0] = "echo riscv64"
        with self.assertRaises(RuntimeError):
            self.replay()

    def test_changed_repository(self):
        self.report["repository"] = run.guest_repository("nju" if run.REPO == run.guest_repository("tuna") else "tuna")
        with self.assertRaisesRegex(RuntimeError, "repository"):
            self.replay()

    def test_changed_download_source(self):
        row = next(r for r in self.lines if "/root/curl.tar.gz " in r[0])
        row[0] = row[0].replace(run.REPO, "https://example.invalid/main")
        with self.assertRaises(RuntimeError):
            self.replay()

    def test_wrong_version(self):
        self.report["versions"]["jq"] = "1.1-r0"
        with self.assertRaisesRegex(RuntimeError, "install evidence"):
            self.replay()

    def test_missing_or_repeated(self):
        original = self.lines[:]
        for lines in (original[:-1], original + [original[-1]], original[:8] + original[9:]):
            self.lines = lines
            with self.assertRaises(RuntimeError):
                self.replay()

    def test_retry_not_masked(self):
        self.lines.insert(4, [run.APK + "update", 1, "TLS: unspecified error"])
        with self.assertRaises(RuntimeError):
            self.replay()

    def test_index_replay_authenticates_every_retry(self):
        cmd = run.APK + "update"
        self.lines = [[cmd, 4, "TLS: unspecified error"], [cmd, 0, "OK"]]
        for tamper in (None, "tag", "exit", "certificate"):
            with self.subTest(tamper=tamper):
                raw, inputs, rows = self.capture()
                if tamper == "tag":
                    inputs[0]["data"] = inputs[1]["data"]
                elif tamper == "exit":
                    rows[0]["exit"] = 5
                elif tamper == "certificate":
                    raw = raw.replace(b"unspecified", b"certificate")
                    rows[0]["output"] = rows[0]["output"].replace("unspecified", "certificate")
                guest = audit.Replay(self.arch, raw, inputs, rows, replay_index_retries=True)
                report = {}
                with patch.object(run, "command", guest.command):
                    if tamper:
                        with self.assertRaises(RuntimeError):
                            run.apk_online(guest, "update", report)
                    else:
                        self.assertEqual(run.apk_online(guest, "update", report).strip(), "OK")
                        self.assertEqual(report["retries"], [dict(command=cmd, exit=4)])
                        self.assertEqual(guest.pos, 2)

    def test_error_with_zero_exit(self):
        self.lines[4][2] += "\nERROR: failed"
        with self.assertRaises(RuntimeError):
            self.replay()

    def test_wrong_sqlite_result(self):
        row = next(row for row in self.lines if row[2] == "2|11")
        row[2] = "2|11\n2|12"
        with self.assertRaises(RuntimeError):
            self.replay()

    def test_serial_mismatch(self):
        raw, inputs, rows = self.capture()
        rows[0]["output"] += "edited"
        with self.assertRaises(RuntimeError):
            audit.Replay(self.arch, raw, inputs, rows).replay(True, self.report)

    def test_bad_download(self):
        row = next(r for r in self.lines if r[0] == "sha256sum /root/curl.tar.gz")
        row[2] = row[2].replace("a"*64, "c"*64)
        with self.assertRaises(run.ApplicationFailure):
            self.replay()

    def test_bad_shutdown_or_duplicate_tag(self):
        raw, inputs, rows = self.capture()
        for edited in (raw.replace(b"status=0", b"status=1"), raw.replace(b"G_0000000001", b"G_0000000000")):
            with self.assertRaises(RuntimeError):
                audit.Replay(self.arch, edited, inputs, rows)

    def test_duplicate_json_field(self):
        with self.assertRaises(RuntimeError):
            audit.unique([("exit", 1), ("exit", 0)])


class LoongArchReplayTests(ReplayTests):
    arch = "loongarch64"


if __name__ == "__main__":
    unittest.main()
