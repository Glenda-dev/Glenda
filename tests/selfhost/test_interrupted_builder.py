"""An interrupted VM may release only its own temporary authorization."""
import json
import os
from pathlib import Path
import subprocess as sp
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[2]/"tools/selfhost"))
import evidence as ev
import interrupted_builder as recovery

KEY = "ssh-ed25519 " + "A"*68 + " trial"
AUTH = f"echo '{KEY}' >/root/.ssh/authorized_keys"


def write(path, data):
    path.write_text(json.dumps(data))


def transcript(folder, commands, status=0):
    inputs, serial = [], bytearray()
    for i, command in enumerate(commands):
        tag = f"G_{i:010x}"
        inputs.append(dict(offset=len(serial), data=command + r"; printf '\n%s=%s\n' " + tag + ' "$?"\n'))
        serial.extend(f"{tag}={status}\n".encode())
    write(folder/"input.json", inputs)
    (folder/"serial.log").write_bytes(serial)
    return ev.digest(folder/"serial.log")


class InterruptedBuilder(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.old = self.root/"old"
        self.boot = self.old/"builder"
        self.boot.mkdir(parents=True)
        self.disk = self.root/"test.ext4"
        with self.disk.open("xb") as out:
            out.truncate(16 << 20)
        sp.run(["mkfs.ext4", "-q", self.disk], check=True)
        self.current = dict(arch="aarch64", commit="a"*40, workload="glenda",
                            remote=ev.rebuild.REMOTE, resume=True)
        (self.old/"build.log").write_text("building\n")
        (self.old/"git.log").write_text("a"*40+"\n")
        self.report = self.current | dict(status="failed", build_exit=255,
                                         git_log_sha256=ev.digest(self.old/"git.log"),
                                         build_log_sha256=ev.digest(self.old/"build.log"))
        write(self.old/"report.json", self.report)
        write(self.boot/"launch.json", dict(command=[
            "-drive", f"if=none,format=raw,id=root,file={self.disk}"]))
        self.result = dict(returncode=-9, layer=ev.digest(self.disk),
                           serial=transcript(self.boot, [recovery.CREATE, AUTH]))
        write(self.boot/"result.json", self.result)

    def record(self):
        ev.rebuild.record_interruption(self.old, self.disk, self.report)

    def test_only_stopped_builders(self):
        for report in (self.report | dict(build_exit=2), self.report):
            write(self.boot/"result.json", self.result | dict(returncode=0 if report is self.report else -9))
            ev.rebuild.record_interruption(self.old, self.disk, report)
            self.assertFalse((self.old/"stopped.fsck").exists())
        write(self.boot/"result.json", self.result)
        self.record()
        recovered = self.current.copy()
        self.assertEqual(recovery.prepare(self.old, self.disk, recovered), recovery.cleanup(KEY))
        self.assertEqual(recovered["recovered_from"], ev.digest(self.old/"report.json"))
        for change in (dict(arch="x86_64"), dict(resume=False), dict(commit="b"*40),
                       dict(input_manifest_sha256="1"*64)):
            with self.assertRaises(RuntimeError):
                recovery.prepare(self.old, self.disk, self.current | change)
        with self.assertRaisesRegex(RuntimeError, "different work"):
            recovery.prepare(self.old, self.old/"build.log", self.current)
        (self.old/"stopped.fsck").unlink()
        with self.assertRaisesRegex(RuntimeError, "stopped volume evidence"):
            recovery.prepare(self.old, self.disk, self.current)

    def test_linux_interruption_is_workload_specific(self):
        report = self.report | dict(workload="linux")
        write(self.old/"report.json", report)
        ev.rebuild.record_interruption(self.old, self.disk, report)
        with self.assertRaisesRegex(RuntimeError, "identity mismatch"):
            recovery.prepare(self.old, self.disk, self.current)
        linux = self.current | dict(workload="linux")
        self.assertEqual(recovery.prepare(self.old, self.disk, linux), recovery.cleanup(KEY))

    def test_auth_record(self):
        for commands, status in (([recovery.CREATE, AUTH, AUTH], 0), ([AUTH], 0),
                                 ([recovery.CREATE, AUTH], 1), ([recovery.CREATE, AUTH+"; true"], 0)):
            serial = transcript(self.boot, commands, status)
            write(self.boot/"result.json", self.result | dict(serial=serial))
            with self.assertRaises(RuntimeError):
                recovery.credential(self.old)
        with self.assertRaises(RuntimeError):
            recovery.cleanup(KEY+"'; exit 0")

    def cleanup(self, want_success=False):
        # Exercise the exact shell predicates against a temporary directory.
        cmd = recovery.cleanup(KEY).replace("/root/.ssh", str(self.root/".ssh")).removesuffix(" && sync")
        self.assertNotIn("/root", cmd)
        result = sp.run(["sh", "-c", cmd], cwd=self.root, capture_output=True)
        self.assertEqual(result.returncode == 0, want_success)

    def test_preserves_changed_directory(self):
        folder = self.root/".ssh"
        folder.mkdir()
        auth = folder/"authorized_keys"
        other = self.root/"other"
        value = KEY+"\n"
        auth.write_text(value+"another\n")
        self.cleanup()
        self.assertEqual(auth.read_text(), value+"another\n")
        auth.write_text(value)
        (folder/".hidden").touch()
        self.cleanup()
        (folder/".hidden").unlink()
        os.link(auth, other)
        self.cleanup()
        auth.unlink()
        auth.symlink_to(other)
        self.cleanup()
        self.assertTrue(auth.is_symlink())
        auth.unlink()
        other.rename(auth)
        folder.rename(other)
        folder.symlink_to(other)
        self.cleanup()
        self.assertEqual(auth.read_text(), value)
        folder.unlink()
        other.rename(folder)
        self.cleanup(want_success=True)
        self.assertFalse(folder.exists())

    def test_recovery_link(self):
        current = self.root/"new"
        boot = current/"builder"
        boot.mkdir(parents=True)
        pin = ev.digest(self.old/"report.json")
        previous = dict(interrupted=True, report=pin)
        write(current/"report.json", dict(recovered_from=pin))
        cleanup = recovery.cleanup(KEY)
        transcript(boot, [cleanup, recovery.CREATE])
        attempt = {}
        ev.recovery_link(self.old, current, previous, attempt)
        self.assertEqual(attempt["recovered_from"], pin)
        for prior in (None, {}, dict(report="a"*64, interrupted=True)):
            with self.assertRaises(RuntimeError):
                ev.recovery_link(self.old, current, prior, {})
        for commands in ([recovery.CREATE], [recovery.CREATE, cleanup], [cleanup, recovery.CREATE, AUTH]):
            transcript(boot, commands)
            with self.assertRaises(RuntimeError):
                ev.recovery_link(self.old, current, previous, {})


if __name__ == "__main__":
    unittest.main()
