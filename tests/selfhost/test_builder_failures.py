"""Transport retry limits and failures during builder shutdown."""
from pathlib import Path
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2]/"tools/selfhost"))
import rebuild


class BuilderFailures(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.args = SimpleNamespace(output=Path(directory.name), commit="a"*40, resume=False)
        self.client = Mock()
        self.report = {}
        self.log = self.args.output/"git.log"
        self.clone = b"Cloning into 'src'...\n"
        self.reset = subprocess.CompletedProcess([], 128, b"", self.clone +
            b"fatal: unable to access 'https://github.com/Glenda-dev/Glenda.git/': "
            b"Recv failure: Connection reset by peer\n")

    def test_rebuild_and_reboot_all_selected_targets(self):
        root = self.args.output
        disk = root/"work"
        disk.touch(mode=0o600)
        for builder, four in (("aarch64", False), ("x86_64", True), ("loongarch64", True)):
            targets = rebuild.alpine.SUPPORTED if four else rebuild.alpine.THREE
            out = root/builder
            argv = ["rebuild.py", builder, "--commit", self.args.commit, "--output", str(out),
                    "--disk", str(disk), "--inputs", str(root)]
            if four:
                argv.extend(["--targets", *targets])
            with (patch.object(sys, "argv", argv), patch.object(rebuild, "TARGET", root),
                  patch.object(rebuild.os, "umask"), patch("builtins.print"),
                  patch.object(rebuild.sp, "check_output", return_value=self.args.commit+" refs/heads/next"),
                  patch.object(rebuild.verify_inputs, "validate", return_value=("f"*64, 10)) as inputs,
                  patch.object(rebuild, "build", side_effect=lambda args, rec: rec.update(image="a", bootstrap="b")),
                  patch.object(rebuild, "extract", return_value=dict(image="a")) as extract,
                  patch.object(rebuild, "reboot", return_value=dict(status="pass")) as reboot):
                rebuild.main()
            inputs.assert_called_once_with(root, self.args.commit, four_targets=four)
            extract.assert_called_once_with(disk, out/"media", list(targets))
            self.assertEqual([call.args[0] for call in reboot.call_args_list], list(targets))
            self.assertEqual(set(rebuild.alpine.read(out/"report.json")["reboot"]), set(targets))

    def attempt(self, *results):
        self.client.run.side_effect = results
        rebuild.clone_source(self.client, self.args, self.report)

    @patch.object(rebuild.time, "sleep")
    def test_retry_preserves_diagnostics_and_verifiable_head(self, sleep):
        head = (self.args.commit+"\n").encode()
        self.attempt(self.reset, subprocess.CompletedProcess([], 0, head, self.clone))
        self.assertTrue(self.log.read_bytes().startswith(head + self.clone))
        self.assertIn(self.reset.stderr, self.log.read_bytes())
        self.assertEqual(self.report["git_log_sha256"], rebuild.digest(self.log))
        sleep.assert_called_once_with(2)
        first, second = self.client.run.call_args_list
        self.assertEqual(first.args, second.args)
        self.assertIn("test ! -L src; if test -e src; then exit 1;", second.args[0])
        self.assertLessEqual(second.kwargs["timeout"], first.kwargs["timeout"])
        self.assertLessEqual(first.kwargs["timeout"], 900)

    @patch.object(rebuild.time, "sleep")
    def test_retry_bound_and_original_deadline(self, sleep):
        with self.assertRaisesRegex(RuntimeError, "checkout failed"):
            self.attempt(self.reset, self.reset, self.reset)
        self.assertEqual(self.log.read_bytes().count(self.reset.stderr), 3)
        self.assertEqual(sleep.call_count, 2)
        self.assertFalse(self.report)
        with patch.object(rebuild.time, "monotonic", side_effect=[0, 0, 899]):
            with self.assertRaisesRegex(RuntimeError, "checkout failed"):
                self.attempt(self.reset)
        self.assertEqual(sleep.call_count, 2)

    @patch.object(rebuild.time, "sleep")
    def test_no_retry_for_ssh_certificate_identity_or_resume(self, sleep):
        for attempt in (subprocess.CompletedProcess([], 255, b"", self.reset.stderr),
                        subprocess.CompletedProcess([], 128, b"", self.clone+b"certificate rejected"),
                        subprocess.CompletedProcess([], 0, b"b"*40+b"\n", self.clone),
                        subprocess.CompletedProcess([], 128, b"unexpected", self.reset.stderr),
                        subprocess.CompletedProcess([], 128, b"", b"Connection reset by peer")):
            with self.assertRaisesRegex(RuntimeError, "checkout failed"):
                self.attempt(attempt)
        self.args.resume = True
        with self.assertRaisesRegex(RuntimeError, "checkout failed"):
            self.attempt(self.reset)
        sleep.assert_not_called()
        self.assertFalse(self.report)

    def test_shutdown_reports_both_failures_without_serial_content(self):
        guest = Mock()
        guest.proc.poll.return_value = None
        guest.command.side_effect = RuntimeError("private failure details")
        primary = RuntimeError("guest build exited 101")
        rebuild.shutdown_builder(guest, self.report, primary)
        self.assertEqual(str(primary), "guest build exited 101")
        self.assertTrue(self.report["shutdown_failed"])
        self.assertEqual(len(primary.__notes__), 1)
        self.assertNotIn("private", primary.__notes__[0].split("Inspect")[0])
        with self.assertRaisesRegex(RuntimeError, "private failure details"):
            rebuild.shutdown_builder(guest, {})

    def test_post_reap_flush_failure_is_not_accepted(self):
        guest = Mock()
        guest.proc.poll.return_value = 0
        guest.serial = b"GLENDA:FLUSH status=0\r\nGLENDA:ENVIRONMENT_REAPED\r\n"
        rebuild.shutdown_builder(guest, self.report)
        self.assertFalse(self.report)
        guest.serial += b"GLENDA:BLOCK_ERROR op=6 offset=0 bytes=0 status=-110\r\n"
        with self.assertRaisesRegex(RuntimeError, "shutdown"):
            rebuild.shutdown_builder(guest, self.report)
        self.assertTrue(self.report["shutdown_failed"])


if __name__ == "__main__":
    unittest.main()
