"""Exercise large-volume launch without a disk, emulator or key material."""
from contextlib import redirect_stderr
import importlib.util
import hashlib
import io
import json
import signal
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import MagicMock, patch

HERE = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location("large_volume", HERE/"tools/selfhost/run.py")
run = importlib.util.module_from_spec(spec)
spec.loader.exec_module(run)
BASE = ["aarch64", "--disk", "unused"]


class RunTests(unittest.TestCase):
    def test_arguments(self):
        for flags in (["--ssh", "--ssh-command", "true"], ["--ssh-command", "  "], ["--ssh"],
                      ["--cpus", "0"], ["--cpus", "65"], ["--cpus", "01"], ["--cpus", "8,cores=2"],
                      ["--disk", "another"], ["--shell", "--cmdline", "init=/sbin/init"],
                      ["--cmdline", "root=/dev/vdb"]):
            with patch.object(run.sys.stdin, "isatty", return_value=False), \
                    patch.object(run, "command") as cmd, redirect_stderr(io.StringIO()), \
                    self.assertRaises(SystemExit):
                run.main(BASE + flags)
            cmd.assert_not_called()
        with patch.object(run, "command") as cmd, redirect_stderr(io.StringIO()), \
                self.assertRaises(SystemExit):
            run.main(["x86_64", "--disk", ""])
        cmd.assert_not_called()

    def test_launch_validation_reports_usage_error(self):
        with patch.object(run, "command", side_effect=RuntimeError("invalid firmware")), \
                redirect_stderr(io.StringIO()) as errors, self.assertRaises(SystemExit) as stopped:
            run.main(BASE)
        self.assertEqual(stopped.exception.code, 2)
        self.assertIn("invalid firmware", errors.getvalue())

    def test_tty_uses_explicit_character_backend(self):
        with patch.object(run.sys.stdin, "isatty", return_value=True), \
                patch.object(run, "command", return_value=["qemu", "-serial", "stdio"]), \
                patch.object(run.subprocess, "run") as launch:
            launch.return_value.returncode = 0
            self.assertEqual(run.main(BASE), 0)
            launch.assert_called_once_with(["qemu", "-chardev", "stdio,id=glenda-console,signal=off",
                                            "-serial", "chardev:glenda-console"])

    def test_serial_and_persistence(self):
        with patch.object(run, "command", return_value=["qemu", "-serial", "stdio"]) as cmd, \
                patch.object(run.subprocess, "run") as launch, patch.object(run, "ssh_session") as session:
            launch.return_value.returncode = 17
            self.assertEqual(run.main(BASE), 17)
            self.assertFalse(cmd.call_args.kwargs["persist"])
            self.assertEqual(cmd.call_args.kwargs["cpus"], 4)
            session.assert_not_called()
            session.return_value = 37
            remote = "printf '%s' 'a b'; exit 37"
            self.assertEqual(run.main(BASE + ["--ssh-command", remote, "--persist", "--cpus=31"]), 37)
            self.assertEqual(cmd.call_args.kwargs["cpus"], 31)
            self.assertTrue(cmd.call_args.kwargs["persist"])
            self.assertEqual(session.call_args.args[2], remote)
            launch.assert_called_once()

    def setUp(self):
        self.forward = MagicMock()
        self.client = self.forward.connect.return_value.__enter__.return_value
        self.guest = MagicMock()
        self.proc = MagicMock()
        self.proc.poll.return_value = None
        self.guest.command.return_value = (0, "absent\nready\n")
        self.client.execute.return_value = 37

    def session(self, remote="secret\nexit 37"):
        with patch.object(run.ssh, "Forward") as f, patch.object(run.subprocess, "Popen") as proc, \
                patch.object(run.ssh, "Bootstrap", return_value=self.guest):
            f.return_value.__enter__.return_value = self.forward
            proc.return_value.__enter__.return_value = self.proc
            return run.ssh_session(["qemu"], "aarch64", remote)

    def test_directory_selection_and_manifest(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            folder = base / "x86_64"
            (folder / "system").mkdir(parents=True)
            disk = folder / "system.ext4"
            disk.write_bytes(b"system")
            (base / "system.ext4").write_bytes(b"fallback")
            manifest = folder / "system/manifest.json"
            valid = dict(arch="x86_64", machine=62, initial_sha256=hashlib.sha256(b"system").hexdigest())
            manifest.write_text(json.dumps(valid))
            for path in (base, folder):
                self.assertEqual(run.root_volume("x86_64", path, False), disk)
                with self.assertRaisesRegex(ValueError, "explicit private raw file"):
                    run.root_volume("x86_64", path, True)
            for invalid in (dict(arch="aarch64"), dict(machine=183), dict(initial_sha256="0"*64)):
                manifest.write_text(json.dumps(valid | invalid))
                with self.assertRaises(ValueError):
                    run.root_volume("x86_64", base, False)
            disk.unlink()
            with self.assertRaises(FileNotFoundError):
                run.root_volume("x86_64", base, False)

    def test_disk_alias_and_target_metadata(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            src, alias = base / "source", base / "roots/x86_64"
            for folder in (src, alias):
                (folder / "system").mkdir(parents=True)
            disk = src / "system.ext4"
            disk.write_bytes(b"volume")
            raw = base / "private.raw"
            raw.symlink_to(disk)
            link = alias / "system.ext4"
            link.symlink_to(disk)
            (alias.parent / "aarch64").symlink_to(alias, target_is_directory=True)
            manifest = src / "system/manifest.json"
            sidecar = alias / "system/manifest.json"
            valid = dict(arch="x86_64", machine=62, distribution="Debian",
                         initial_sha256=hashlib.sha256(b"volume").hexdigest())
            manifest.write_text(json.dumps(valid))
            for path in (disk, raw, link, alias, alias.parent):
                self.assertEqual(run.root_volume("x86_64", path, False), disk)
                with self.assertRaises(ValueError):
                    run.root_volume("aarch64", path, False)
                with self.assertRaises(ValueError):
                    run.root_volume("x86_64", path, True)
            for mismatch in ({"distribution": "Other"}, {"initial_sha256": "0" * 64}):
                sidecar.write_text(json.dumps(valid | mismatch))
                with self.assertRaisesRegex(ValueError, "conflicting"):
                    run.root_volume("x86_64", alias, False)
            sidecar.write_text(json.dumps(valid))
            self.assertEqual(run.root_volume("x86_64", link, False), disk)
            sidecar.unlink()
            sidecar.symlink_to("missing")
            with self.assertRaises(FileNotFoundError):
                run.root_volume("x86_64", alias, False)
            disk.write_bytes(b"modified")
            with self.assertRaisesRegex(ValueError, "changed"):
                run.root_volume("x86_64", raw, False)

    def test_base_and_unmanaged_raw_volumes(self):
        with tempfile.TemporaryDirectory() as tmp:
            base = Path(tmp)
            raw = base / "work.ext4"
            disk = base / "base.ext4"
            for path in (disk, raw):
                path.write_bytes(b"data")
                self.assertEqual(run.root_volume("aarch64", path, True), path)
            meta = dict(arch="aarch64", machine=183, base_sha256=hashlib.sha256(b"data").hexdigest())
            (base / "manifest.json").write_text(json.dumps(meta))
            self.assertEqual(run.root_volume("aarch64", disk, False), disk)
            with self.assertRaisesRegex(ValueError, "private copy"):
                run.root_volume("aarch64", disk, True)
            self.assertEqual(run.root_volume("aarch64", raw, True), raw)

    def test_missing_server_does_not_install_on_other_roots(self):
        for state in ("debian", "unsupported"):
            self.guest.reset_mock()
            self.forward.reset_mock()
            self.guest.command.side_effect = [(0, "absent"), (0, state)]
            with self.assertRaisesRegex(run.StoppedSessionError, "Guest stopped cleanly"):
                self.session()
            self.forward.connect.assert_not_called()
            self.guest.shutdown.assert_called_once_with(check_authorization=False)
            self.assertEqual(self.guest.command.call_count, 2)

    def test_alpine_mirror_guard(self):
        # Exercise the guest's shell predicate without invoking any package manager.
        self.guest.command.side_effect = [(0, "absent"), (0, "ready")]
        run.prepare_ssh(self.guest, "aarch64")
        predicate = self.guest.command.call_args.args[0]
        for folder in ("etc", "usr", "opt", "sbin", "lib"):
            predicate = predicate.replace(" /" + folder + "/", " ./" + folder + "/")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)

            def result():
                return subprocess.check_output(["sh", "-c", predicate], cwd=root, text=True).strip()

            for name in ("sbin/apk", "lib/apk/db/installed", "etc/alpine-release",
                         "opt/apk/main/aarch64/APKINDEX.tar.gz", "opt/apk/community/aarch64/APKINDEX.tar.gz"):
                path = root / name
                path.parent.mkdir(exist_ok=True, parents=True)
                path.touch(mode=0o700)
            (root / "etc/os-release").write_text("ID=custom\n")
            self.assertEqual(result(), "unsupported")
            (root / "etc/os-release").write_text("ID=alpine\n")
            self.assertEqual(result(), "install")
            (root / "opt/apk/main/aarch64/APKINDEX.tar.gz").unlink()
            self.assertEqual(result(), "unsupported")
            (root / "etc/debian_version").touch()
            self.assertEqual(result(), "debian")

    def test_dash_prompt(self):
        self.guest.expect.return_value = "Debian\n"
        self.assertEqual(self.session(), 37)
        self.guest.command.assert_any_call("PS1='/ # '; export PS1")
        self.guest.expect.assert_any_call("/ # ")

    def test_reuse_and_isolation(self):
        self.assertEqual(self.session(), 37)
        self.client.execute.assert_called_once_with("secret\nexit 37")
        self.assertNotIn("secret", str(self.guest.mock_calls))
        self.assertNotIn("apk ", str(self.guest.mock_calls))
        self.assertFalse(self.guest.streaming)
        self.guest.shutdown.assert_called_once_with()

    def test_install_and_interactive(self):
        self.guest.command.return_value = (0, "absent\ninstall\n")
        self.client.interactive.return_value = 23
        self.assertEqual(self.session(None), 23)
        commands = [c.args[0] for c in self.guest.command.call_args_list]
        self.assertEqual(commands[2], "apk verify /opt/apk/main/aarch64/APKINDEX.tar.gz "
                         "/opt/apk/community/aarch64/APKINDEX.tar.gz")
        self.assertIn("--no-network", commands[3])
        self.assertTrue(commands[3].endswith(" add dropbear"))
        self.assertNotIn("--allow-untrusted", commands[3])
        self.client.execute.assert_not_called()

    def test_preexisting_or_invalid_signature(self):
        for sequence in ([RuntimeError()], [(0, "absent"), (0, "install"), RuntimeError()]):
            self.guest.reset_mock()
            self.guest.command.side_effect = sequence
            with self.assertRaises(RuntimeError):
                self.session()
            self.assertIn("test ! -e /root/.ssh && test ! -L /root/.ssh",
                          self.guest.command.call_args_list[0].args[0])
            self.assertNotIn(" add dropbear", str(self.guest.mock_calls))
            self.forward.connect.assert_not_called()
            self.guest.shutdown.assert_called_once_with(check_authorization=False)

    def test_error_diagnostics_require_clean_shutdown(self):
        for occupied in (True, False):
            for stopped in (True, False):
                with self.subTest(occupied=occupied, stopped=stopped):
                    self.guest.command.return_value = (0, "occupied" if occupied else "absent\nready")
                    self.forward.connect.return_value.__exit__.side_effect = run.ssh.AuthorizationCleanupFailed()
                    self.guest.shutdown.side_effect = None if stopped else RuntimeError("secret")
                    with self.assertRaises(RuntimeError) as failure:
                        self.session()
                    errors = io.StringIO()
                    with patch.object(run, "command"), redirect_stderr(errors), \
                            patch.object(run, "ssh_session", side_effect=failure.exception):
                        self.assertEqual(run.main(BASE + ["--ssh-command", "secret"]), 255)
                    diagnosis = "refused existing authorization" if occupied else "cleanup check failed"
                    expected = (f"SSH {diagnosis}. Guest stopped cleanly." if stopped else
                                "SSH setup, transport or shutdown failed")
                    self.assertEqual(errors.getvalue(), expected + "\n")

    def test_interruption_without_shutdown_is_failure(self):
        self.proc.poll.return_value = 1
        self.client.execute.side_effect = KeyboardInterrupt()
        with self.assertRaises(RuntimeError), redirect_stderr(io.StringIO()):
            self.session()
        self.guest.shutdown.assert_not_called()

    def test_transport_failure_does_not_imply_cleanup_refusal(self):
        for error in (RuntimeError("lost SSH session"), run.ssh.GuestCommandFailed("guest command failed: test")):
            self.guest.reset_mock()
            self.client.execute.side_effect = error
            with self.assertRaises(RuntimeError) as caught:
                self.session()
            self.assertIs(caught.exception, error)
            self.guest.shutdown.assert_called_once_with(check_authorization=False)

    def test_recoverable_failure(self):
        self.client.execute.side_effect = OSError("sensitive")
        with self.assertRaises(OSError):
            self.session()
        self.assertFalse(self.guest.streaming)
        self.forward.connect.return_value.__exit__.assert_called_once()
        self.guest.shutdown.assert_called_once_with(check_authorization=False)
        self.proc.kill.assert_called_once()
        errors = io.StringIO()
        with patch.object(run, "command", return_value=[]), redirect_stderr(errors), \
                patch.object(run, "ssh_session", side_effect=RuntimeError("sensitive")):
            self.assertEqual(run.main(BASE + ["--ssh-command", "sensitive"]), 255)
        self.assertNotIn("sensitive", errors.getvalue())

    def test_disconnect_signals(self):
        for sig in (signal.SIGHUP, signal.SIGTERM):
            with self.subTest(signal=sig):
                saved = signal.signal(sig, signal.SIG_IGN)
                self.addCleanup(signal.signal, sig, saved)
                previous = signal.SIG_IGN
                self.guest.reset_mock()
                self.client.execute.side_effect = lambda cmd: signal.raise_signal(sig)
                with self.assertRaises(KeyboardInterrupt):
                    self.session()
                self.assertFalse(self.guest.streaming)
                self.guest.shutdown.assert_called_once_with(check_authorization=False)
                self.assertEqual(signal.getsignal(sig), previous)

    def test_no_prompt_is_distinct_from_an_ssh_failure(self):
        self.guest.expect.side_effect = RuntimeError("untrusted console output")
        with self.assertRaises(run.BootError):
            self.session()
        self.forward.connect.assert_not_called()
        self.proc.kill.assert_called_once()
        errors = io.StringIO()
        with patch.object(run, "command"), patch.object(run, "ssh_session", side_effect=run.BootError), \
                redirect_stderr(errors):
            self.assertEqual(run.main(BASE + ["--ssh-command", "sensitive"]), 255)
        self.assertIn("--memory-mib", errors.getvalue())
        self.assertNotIn("sensitive", errors.getvalue())

    def test_binary_stdio(self):
        # Stand in for ssh with Python, never execute a user-supplied command.
        script = """
import sys
sys.path.insert(0, 'tools/alpine')
import ssh_session
class Drain:
    def receive(self, wait): return True
echo = 'import sys;sys.stdout.buffer.write(sys.stdin.buffer.read());sys.stderr.buffer.write(bytes([255,0]));sys.exit(37)'
client = ssh_session.Client(Drain(), [sys.executable, '-c', echo, 'destination'])
sys.exit(client.execute('unused'))
"""
        data = bytes(range(256)) * 512
        result = subprocess.run([sys.executable, "-B", "-c", script], cwd=HERE, input=data,
                                capture_output=True, timeout=10)
        self.assertEqual((result.returncode, result.stderr), (37, b"\xff\0"))
        self.assertEqual(result.stdout, data)

    def test_boot_diagnostic_accepts_only_complete_records(self):
        read = b"GLENDA:BLOCK_ERROR op=4 offset=4194304 bytes=4194304 status=-110"
        pending = bytearray(b"GLENDA:ROOT_DEVICE bytes=6442450944\r\n" + read + b"\r\n"
                            b"GLENDA:BLOCK_ERROR op=7 offset=0 bytes=0 status=-5\n"
                            b"GLENDA:FAIL volume read\r\n")
        self.assertEqual(run.guest_diagnostic(pending),
                         "stage=ROOT_DEVICE BLOCK_ERROR op=4 offset=4194304 bytes=4194304 "
                         "status=-110 FAIL volume read")
        for line in (b"x" + read, read + b" secret", read + b"\x00", read + b"\rsecret",
                     read.replace(b"op=4", b"op=3"), read.replace(b"-110", b"-999"),
                     read.replace(b"offset=4194304", b"offset=8589934592"),
                     read.replace(b"bytes=4194304", b"bytes=9999999"),
                     read.replace(b"op=4", b"op=4\x1b[0m"),
                     b"GLENDA:FAIL trap cause=0x10 pc=0x20", b"GLENDA:FAIL volume read secret",
                     b"GLENDA:ROOT_AUTHORIZED epoch=1 secret", b"GLENDA:FAIL " + b"x"*4096):
            with self.subTest(line=line[:60]):
                self.assertEqual(run.guest_diagnostic(line + b"\n" + read), "")

    def test_boot_exit_omits_guest_addresses_and_untrusted_messages(self):
        self.proc.poll.return_value = 1
        self.guest.pending = bytearray(
            b"ssh-ed25519 secret\nGLENDA:BLOCK_ERROR op=3 offset=18446744073709551615 bytes=0 status=-19\n"
            b"GLENDA:FAIL root device capacity\nGLENDA:FAIL trap pc=0xdead\n")
        self.guest.expect.side_effect = RuntimeError("secret")
        with self.assertRaises(run.BootError) as caught:
            self.session()
        errors = io.StringIO()
        with patch.object(run, "command"), patch.object(run, "ssh_session", side_effect=caught.exception), \
                redirect_stderr(errors):
            self.assertEqual(run.main(BASE + ["--ssh-command", "secret"]), 255)
        self.assertIn("QEMU exited before the shell (BLOCK_ERROR op=3 status=-19 FAIL root device capacity)",
                      errors.getvalue())
        for sensitive in ("secret", "18446744073709551615", "0xdead", "ssh-ed25519"):
            self.assertNotIn(sensitive, errors.getvalue())
        self.guest.expect.assert_called_once_with("# ", 480)
        self.proc.kill.assert_not_called()

    def test_shutdown_error_preserves_only_known_guest_tags(self):
        self.guest.pending = bytearray(b"GLENDA:FAIL block reset\nssh-ed25519 secret\n")
        self.guest.shutdown.side_effect = RuntimeError("secret")
        errors = io.StringIO()
        with redirect_stderr(errors), self.assertRaises(RuntimeError):
            self.session()
        self.assertEqual(errors.getvalue(), "Guest diagnostics (FAIL block reset)\n")
        self.guest.shutdown.assert_called_once_with()
        self.proc.kill.assert_called_once()

    def test_early_guest_exit_before_cleanup(self):
        self.proc.poll.return_value = 1
        self.guest.pending = bytearray(b"secret\nGLENDA:BLOCK_ERROR op=6 offset=0 bytes=0 status=-110\n")
        self.client.execute.side_effect = RuntimeError("secret")
        errors = io.StringIO()
        with redirect_stderr(errors), self.assertRaises(RuntimeError):
            self.session()
        self.assertEqual(errors.getvalue(), "QEMU exited before SSH cleanup completed (BLOCK_ERROR op=6 status=-110)\n")
        self.guest.shutdown.assert_not_called()
        self.forward.connect.return_value.__exit__.assert_called_once()


class CleanupTests(unittest.TestCase):
    def test_harness_timeout(self):
        module = importlib.util.spec_from_file_location("large_check", HERE/"tests/selfhost/large_ssh.py")
        harness = importlib.util.module_from_spec(module)
        module.loader.exec_module(harness)
        with patch.object(harness.sp, "Popen") as start:
            proc = start.return_value.__enter__.return_value
            proc.poll.return_value = None
            proc.communicate.side_effect = subprocess.TimeoutExpired("test", 900)
            proc.wait.side_effect = subprocess.TimeoutExpired("test", 600)
            with self.assertRaises(subprocess.TimeoutExpired):
                harness.execute(["unused"], b"")
            proc.send_signal.assert_called_once_with(signal.SIGINT)
            proc.kill.assert_called_once()

    def test_existing_and_dangling_links(self):
        for variant in ("directory", "linked", "dangling"):
            with tempfile.TemporaryDirectory() as tmp:
                path = Path(tmp) / "trial"
                target = Path(tmp) / "target"
                if variant == "directory":
                    path.mkdir()
                else:
                    if variant == "linked":
                        target.mkdir()
                    path.symlink_to(target)
                def check(cmd):
                    return 0, subprocess.check_output(
                        ["sh", "-c", cmd.replace("/root/.ssh", "./trial")], cwd=tmp, text=True)
                guest = MagicMock()
                guest.command.side_effect = check
                with self.assertRaisesRegex(RuntimeError, "refused"):
                    run.prepare_ssh(guest, "aarch64")
                guest.command.assert_called_once()
                self.assertTrue(path.is_dir() or path.is_symlink())

    def test_session_cannot_remove_replaced_authorizations(self):
        # Local fixture only. No emulator, key generation, or actual home.
        for swap in ("link", "directory", "file", "ordinary"):
            with self.subTest(swap=swap), tempfile.TemporaryDirectory() as temp:
                base = Path(temp)
                (base / "state").mkdir()
                target = base / "protected"
                target.mkdir()
                marker = target / "authorized_keys"
                marker.write_text("keep")
                guest = MagicMock()
                def command(text):
                    if text.startswith(("dropbearkey ", "/usr/sbin/dropbear ", "sleep ", "kill ")):
                        return 0, ""
                    text = text.replace("/root/.ssh", "./trial").replace("/run/", "./state/")
                    if subprocess.run(["sh", "-c", text], cwd=base, capture_output=True).returncode:
                        raise RuntimeError("cleanup refused")
                    return 0, ""
                guest.command.side_effect = command
                forward = run.ssh.Forward()
                forward.key = MagicMock()
                forward.key.with_suffix.return_value.read_text.return_value = "ssh-ed25519 AA trial"
                forward.client = MagicMock()
                with self.assertRaises(RuntimeError):
                    with forward.connect(guest):
                        trial = base / "trial"
                        if swap == "ordinary":
                            raise RuntimeError("disconnect")
                        if swap == "file":
                            (trial / "authorized_keys").write_text("keep")
                            marker = trial / "authorized_keys"
                        else:
                            trial.rename(base / "moved")
                            if swap == "link":
                                trial.symlink_to(target)
                            else:
                                target.rename(trial)
                                marker = trial / "authorized_keys"
                self.assertTrue(marker.exists() and marker.read_text() == "keep")
                if swap == "ordinary":
                    self.assertFalse((base / "trial").exists())


if __name__ == "__main__":
    unittest.main()
