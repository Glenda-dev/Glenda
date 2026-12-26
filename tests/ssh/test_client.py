"""Local test of the SSH subprocess wrapper and its serial-drain loop."""
from contextlib import redirect_stderr, redirect_stdout
import io
import json
from pathlib import Path
import subprocess
import signal
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True

from openssh import security_events, check_events
import ssh


class CommandTests(unittest.TestCase):
    def test_custom_auth_is_explicit_and_bound_to_sessions(self):
        from openssh import AUTH_PATH, AUTH_STOCK_SHA, AUTH_VERSION, auth_check
        from summarize import auth_evidence

        with tempfile.TemporaryDirectory() as folder:
            out = Path(folder)
            pin = "a"*64
            positions = [1, 11, 21, 31]
            calls = [dict(start=n-1, end=n+2, auth_exec=n) for n in positions]
            report = dict(custom_auth_sha256=pin, version=AUTH_VERSION, connections=calls)
            cmd, lines = auth_check(pin)
            (out / "commands.jsonl").write_text(json.dumps(
                dict(command=cmd, exit=0, output="\n".join(lines))))
            (out / "auth-exec.json").write_text(json.dumps(dict(path=AUTH_PATH, offsets=positions)))
            proof = auth_evidence(out, report, "loongarch64", pin)
            self.assertEqual(proof["custom_auth_sha256"], pin)
            for bad in (None, "b"*64, AUTH_STOCK_SHA):
                with self.assertRaises(RuntimeError):
                    auth_evidence(out, report, "loongarch64", bad)
            with self.assertRaises(RuntimeError):
                auth_evidence(out, report, "aarch64", pin)
            calls[0]["start"] = 2
            with self.assertRaises(RuntimeError):
                auth_evidence(out, report, "loongarch64", pin)

    def test_reject_conflicting_or_empty_modes_before_boot(self):
        for invalid in (["--command", "  "], ["--shell", "--command", "date"],
                        ["--server", "openssh", "--mirror", "local"]):
            with self.subTest(invalid=invalid), patch.object(ssh, "check") as boot:
                with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit) as exit:
                    ssh.main(["riscv64", *invalid])
                self.assertEqual(exit.exception.code, 2)
                boot.assert_not_called()

    def test_command_status_and_quiet_progress(self):
        remote = "printf '%s' 'one two' && exit 37"
        def boot(*args, **kwargs):
            print("private bootstrap progress")
            self.assertEqual(kwargs["remote"], remote)
            return {"remote_exit": 37}
        output = io.StringIO()
        with patch.object(ssh, "check", side_effect=boot), redirect_stdout(output):
            self.assertEqual(ssh.main(["aarch64", "--command", remote]), 37)
        self.assertEqual(output.getvalue(), "")

    def test_shell_returns_guest_status(self):
        with patch.object(ssh, "check", return_value={"remote_exit": 23}), redirect_stdout(io.StringIO()):
            for arch in ("x86_64", "loongarch64"):
                self.assertEqual(ssh.main([arch, "--shell"]), 23)

    def test_stop_unwinds_launcher_and_restores_signal_handlers(self):
        for sig in (signal.SIGHUP, signal.SIGTERM):
            with self.subTest(signal=sig), patch.object(ssh, "check") as boot:
                previous = signal.getsignal(sig)
                boot.side_effect = lambda *a, **kw: signal.raise_signal(sig)
                self.assertEqual(ssh.main(["x86_64", "--command", "cat"]), 130)
                self.assertEqual(signal.getsignal(sig), previous)


class EvidenceTests(unittest.TestCase):
    def test_security_events(self):
        for arch, root, prctl in (("aarch64", 51, 167), ("riscv64", 51, 167), ("x86_64", 161, 157)):
            raw = (f"GLENDA:TRACE t=4 a={root} b=0x10 c=0x0 d=0x0\n"
                   f"GLENDA:TRACE t=4 a={prctl} b=0x26 c=0x1 d=0x0\n"
                   f"GLENDA:TRACE t=4 a={prctl} b=0x16 c=0x2 d=0x0\n").encode()
            rows = security_events(arch, raw)
            check_events(rows, False)
            with self.assertRaises(RuntimeError):
                check_events(rows, True)
            for bad in (raw.replace(b"0x16", b"0x17"), raw.replace(b"0x2 ", b"0x1 "),
                        raw.replace(b"t=4", b"t=5", 1), raw.replace(b"d=0x0", b"d=0xffffffffffffffff", 1)):
                with self.assertRaises(RuntimeError):
                    check_events(security_events(arch, bad), False)


class ClientTests(unittest.TestCase):
    def receive(self, wait):
        self.seen = self.path.read_bytes()
        return True

    def test_private_forward(self):
        cmd = ["qemu", "-netdev", "user,id=net0"]
        with ssh.Forward() as f:
            self.assertTrue(f.key.is_file())
            self.assertFalse(f.key.stat().st_mode & 0o077)
            self.assertGreater(f.port, 0)
            forwarded = f.forward(cmd)
            self.assertEqual(forwarded[-1], f"user,id=net0,hostfwd=tcp:127.0.0.1:{f.port}-:2222")
            self.assertEqual(cmd[-1], "user,id=net0")
            with self.assertRaises(RuntimeError):
                f.forward(forwarded)
            with self.assertRaises(RuntimeError):
                f.forward(cmd * 2)
            client = f.client(self, f.key.with_suffix(".pub").read_text())
            self.assertIn("StrictHostKeyChecking=yes", client.args)
            self.assertIn("PreferredAuthentications=publickey", client.args)
            self.assertIn("IdentityAgent=none", client.args)
            hosts = (f.directory / "known_hosts").read_text()
            self.assertTrue(hosts.startswith(f"[127.0.0.1]:{f.port} ssh-ed25519 "))
            with self.assertRaises(RuntimeError):
                f.client(self, "")
        self.assertFalse(f.directory.exists())

    def test_stream(self):
        script = "printf one; printf two >&2; sleep .35; cat; exit 37"
        with tempfile.TemporaryDirectory() as work:
            self.path = Path(work) / "binary"
            self.seen = None
            with self.path.open("wb") as log:
                result = ssh.Client(self, ["sh", "-c"]).run(script, data=b"a\0b", log=log)
            self.assertEqual(self.seen, b"onetwo")
            self.assertEqual(self.path.read_bytes(), b"onetwoa\0b")
            self.assertEqual(result.returncode, 37)
            self.assertIsNone(result.stdout)
            self.assertIsNone(result.stderr)

    def test_pipes(self):
        result = ssh.Client(self, ["sh", "-c"]).run("cat; printf two >&2; exit 23", data=b"one")
        self.assertIsInstance(result, subprocess.CompletedProcess)
        self.assertEqual((result.returncode, result.stdout, result.stderr), (23, b"one", b"two"))


if __name__ == "__main__":
    unittest.main()
