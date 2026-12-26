"""Exercise the local terminal and authorization cleanup without a guest."""
import os
from pathlib import Path
import pty
import select
import signal
import subprocess
import sys
import tempfile
import termios
import unittest
from unittest.mock import MagicMock, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools/alpine"))
import ssh_session as ssh
sys.path.pop(0)


class ForegroundTests(unittest.TestCase):
    def test_streaming_preserves_split_storage_errors_until_shutdown(self):
        for marker in (b"GLENDA:BLOCK_ERROR op=6 offset=0 bytes=0 status=-110\n",
                       b"GLENDA:FLUSH status=-5\r\n", b"GLENDA:STOP_FAILED\n",
                       b"GLENDA:FLUSH status=0\r\n"):
            with self.subTest(marker=marker):
                proc = MagicMock()
                proc.wait.return_value = 0
                guest = ssh.Bootstrap(proc)
                guest.streaming = True
                with patch.object(ssh.select, "select", return_value=([1], [], [])), \
                     patch.object(ssh.os, "read", side_effect=[
                         marker[:10], marker[10:-1], marker[-1:]+b"x"*1024, b"GLENDA:FLUSH status=0\n"]):
                    for _ in range(4):
                        self.assertTrue(guest.receive(.1))
                self.assertLessEqual(len(guest.pending), 32)
                with patch.object(guest, "expect"), patch.object(guest, "command"), \
                     patch.object(guest, "receive", return_value=False):
                    if b"status=0" in marker:
                        guest.shutdown()
                    else:
                        with self.assertRaisesRegex(RuntimeError, "storage failure"):
                            guest.shutdown()
                    proc.wait.assert_called_once_with(timeout=10)

    def test_raw_terminal_restored(self):
        child = [sys.executable, "-B", "-c",
                 "import tty,os,time; tty.setraw(0); os.write(0,b'!'); time.sleep(10)"]
        for error in (KeyboardInterrupt, RuntimeError):
            with self.subTest(error=error):
                master, slave = pty.openpty()
                self.addCleanup(os.close, master)
                self.addCleanup(os.close, slave)
                saved = termios.tcgetattr(slave)

                def receive(wait):
                    self.assertTrue(select.select([master], [], [], 3)[0])
                    self.assertEqual(os.read(master, 1), b"!")
                    self.assertNotEqual(termios.tcgetattr(slave), saved)
                    if error is KeyboardInterrupt:
                        raise KeyboardInterrupt
                    return False

                guest = MagicMock()
                guest.receive.side_effect = receive
                popen = subprocess.Popen
                with os.fdopen(slave, "rb", closefd=False) as terminal, \
                        patch.object(sys, "stdin", terminal), patch.object(sys, "stdout", terminal), \
                        patch.object(ssh.sp, "Popen", side_effect=lambda args: popen(args, stdin=slave)), \
                        self.assertRaises(error):
                    ssh.interactive(guest, child)
                self.assertEqual(termios.tcgetattr(slave), saved)

    def test_signal_during_mkdir(self):
        guest = MagicMock()
        forward = ssh.Forward()
        forward.key = MagicMock()
        forward.key.with_suffix.return_value.read_text.return_value = "ssh-ed25519 AA trial"
        calls = []

        def command(text):
            calls.append(text)
            if text.startswith("mkdir "):
                signal.raise_signal(signal.SIGINT)
                calls.append("mkdir finished")
            return 0, ""

        guest.command.side_effect = command
        with self.assertRaises(KeyboardInterrupt):
            with forward.connect(guest):
                self.fail("interrupt lost")
        self.assertEqual(calls[1], "mkdir finished")
        self.assertIn("rmdir /root/.ssh", calls[2])
        self.assertTrue(calls[3].startswith("rm -f /run/"))

    def test_cleanup_failures(self):
        for failure in ("mkdir", "write", "after_write", "changed", "runtime_files"):
            with self.subTest(failure=failure), tempfile.TemporaryDirectory() as tmp:
                auth = Path(tmp) / "trial"
                key = auth / "authorized_keys"
                if failure == "mkdir":
                    auth.mkdir()
                    key.write_text("keep")

                def command(text):
                    if text.startswith(("dropbearkey ", "/usr/sbin/dropbear ", "sleep ", "kill ")):
                        return 0, ""
                    if text.startswith("rm -f /run/") and failure == "runtime_files":
                        raise RuntimeError("runtime cleanup")
                    writing = text.startswith("echo ")
                    if writing and failure == "write":
                        raise RuntimeError("write failed")
                    local = text.replace("/root/.ssh", "./trial").replace("/run/", "./state/")
                    if subprocess.run(["sh", "-c", local], cwd=tmp, capture_output=True).returncode:
                        raise ssh.GuestCommandFailed("guest command failed")
                    if writing and failure == "after_write":
                        raise RuntimeError("lost confirmation")
                    return 0, ""

                guest = MagicMock()
                guest.command.side_effect = command
                forward = ssh.Forward()
                forward.key = MagicMock()
                forward.key.with_suffix.return_value.read_text.return_value = "ssh-ed25519 AA trial"
                forward.client = MagicMock()
                expected = ssh.AuthorizationCleanupFailed if failure == "changed" else RuntimeError
                with self.assertRaises(expected) as raised:
                    with forward.connect(guest):
                        self.assertIn(failure, ("changed", "runtime_files"))
                        if failure == "changed":
                            key.write_text("keep")
                self.assertEqual(isinstance(raised.exception, ssh.AuthorizationCleanupFailed), failure == "changed")
                if failure in ("mkdir", "changed"):
                    self.assertEqual(key.read_text(), "keep")
                else:
                    self.assertFalse(auth.exists())


if __name__ == "__main__":
    unittest.main()
