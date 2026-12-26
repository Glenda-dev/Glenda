"""Keep guest-side apk validation specific to the requested build."""
from contextlib import redirect_stdout
from io import StringIO
import json
from pathlib import Path
import subprocess
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import MagicMock

# rebuild also imports tests/alpine. Restore unittest's discovery order
# because both trees have a test_evidence.py.
before = sys.path.copy()
try:
    sys.path.insert(0, str(Path(__file__).resolve().parents[2]/"tools/selfhost"))
    import evidence
    import rebuild
finally:
    sys.path[:] = before


class BuildTools(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name)
        (self.path/"builder").mkdir()
        (self.path/"builder/launch.json").write_text("{}")
        self.log = self.path/rebuild.SSH_LOG

    @staticmethod
    def output(names):
        return "".join(f"({i}/{len(names)}) Installing {name} (1-r0)\n"
                       for i, name in enumerate(names, 1)) + "OK: 11.0 MiB in 31 packages\n"

    def attempt(self, workload="glenda", resume=False):
        self.log.unlink(missing_ok=True)
        report = dict(workload=workload, resume=resume, arch="riscv64", commit="a"*40)
        indexes = rebuild.indexes(report["arch"])
        daemon = [] if resume else sorted(rebuild.DAEMON)
        guest = MagicMock(serial=bytearray())
        inputs = []

        def command(cmd, timeout=90):
            tag = f"G_{len(inputs):010x}"
            text = cmd + r"; printf '\n%s=%s\n' " + tag + ' "$?"\n'
            inputs.append(dict(data=text, offset=len(guest.serial)))
            out = ""
            if cmd.startswith("apk verify "):
                out = "".join(f"{path}: OK\n" for path in indexes)
            if cmd == rebuild.BOOTSTRAP:
                out = self.output(daemon)
            guest.serial.extend((text + out + tag + "=0\n").encode())
            return 0, out

        guest.command.side_effect = command
        selected = rebuild.bootstrap(guest, report["arch"], resume)
        calls = [c.args[0] for c in guest.command.call_args_list]
        self.assertEqual(calls[1], "apk verify " + " ".join(indexes))
        self.assertEqual(calls[-1], rebuild.BOOTSTRAP)
        self.assertIn("--no-network", calls[-1])
        self.assertNotIn(rebuild.APK, calls)
        self.assertEqual(rebuild.PRISTINE in calls, not resume)
        command("mkdir -m 700 /root/.ssh")
        command("echo 'ssh-ed25519 " + "A"*68 + " trial' >/root/.ssh/authorized_keys")
        command("sleep 1 && kill -0 $(cat /run/glenda-ssh-abcdef012345.proc)")
        client = MagicMock(guest=guest)
        tools = rebuild.BUILD_TOOLS[workload]
        bulk = [] if resume else [t for t in tools if t != "dropbear"]
        client.run.side_effect = [subprocess.CompletedProcess([], 0, text.encode(), b"")
                                  for text in (self.output(bulk), "".join(t+"\n" for t in tools))]
        rebuild.install(client, self.path, report, selected)
        self.assertEqual([(c.args[0], c.kwargs["timeout"]) for c in client.run.call_args_list],
                         [(rebuild.APK+" 2>&1", 1800), ("apk info -e "+" ".join(tools)+" && sync", 240)])
        command("sync")
        return report, inputs, bytes(guest.serial)

    def test_fresh_and_resume(self):
        for workload, tools in rebuild.BUILD_TOOLS.items():
            for resume in (True, False):
                rec, inputs, serial = self.attempt(workload, resume)
                found = evidence.package_evidence(self.path, rec, inputs, serial)
                self.assertEqual(set(found), set() if resume else set(tools) | rebuild.DAEMON)
                self.assertNotIn("ssh-ed25519", self.log.read_text())

    def test_no_legacy_fallback(self):
        rec, inputs, raw = self.attempt()
        self.log.unlink()
        with self.assertRaises(RuntimeError):
            evidence.package_evidence(self.path, rec, inputs, raw)
        del rec["apk_ssh_sha256"]
        with self.assertRaises(RuntimeError):
            evidence.package_evidence(self.path, rec, inputs, raw)

    def test_log_binding(self):
        rec, inputs, raw = self.attempt()
        for modified in (raw.replace(b"A"*68, b"B"*68), raw.replace(b"=0", b"=1")):
            with self.assertRaises(RuntimeError):
                evidence.package_evidence(self.path, rec, inputs, modified)
        self.log.write_bytes(self.log.read_bytes()+b" ")
        with self.assertRaises(RuntimeError):
            evidence.package_evidence(self.path, rec, inputs, raw)

    def test_reject_rehashed_lies(self):
        for change in (lambda steps: steps.pop(), lambda steps: steps.append(steps[0]),
                       lambda steps: steps.reverse(), lambda steps: steps[1].update(exit=1),
                       lambda steps: steps[0].update(stderr="ERROR: failed"),
                       lambda steps: steps[0].update(command="apk add git"),
                       lambda steps: steps[0].update(stdout=self.output([])),
                       lambda steps: steps[0].update(stdout=self.output(["git", "git"])),
                       lambda steps: steps[0].update(stdout=steps[0]["stdout"].replace("(2/", "(1/")),
                       lambda steps: steps[1].update(stdout="git\n"),
                       lambda steps: steps[0].update(stdout=steps[0]["stdout"]*2)):
            rec, inputs, raw = self.attempt()
            record = json.loads(self.log.read_bytes())
            change(record["steps"])
            self.log.write_text(json.dumps(record, sort_keys=True)+"\n")
            rec["apk_ssh_sha256"] = rebuild.digest(self.log)
            with self.assertRaises(RuntimeError):
                evidence.package_evidence(self.path, rec, inputs, raw)

    def test_refuse_preinstalled_or_incomplete_bootstrap(self):
        for names in ([], ["dropbear"], sorted(rebuild.DAEMON | {"git"})):
            with self.assertRaises(RuntimeError):
                rebuild.daemon_packages(self.output(names).splitlines(), False)

    def test_linux_without_glenda_toolchain(self):
        with tempfile.TemporaryDirectory() as d, redirect_stdout(StringIO()):
            args = SimpleNamespace(linux=True, arch="x86_64", show_ssh=False,
                                   commit="a"*40, resume=False, timeout=30,
                                   output=Path(d), targets=[])
            report = {}
            client = MagicMock()
            client.run.side_effect = [subprocess.CompletedProcess([], 0, out, b"")
                                      for out in [b"x86_64\n", (args.commit+"\n").encode(), b""]]
            rebuild.run_build(client, args, report)
            probe, checkout, build = [c.args[0] for c in client.run.call_args_list]
            self.assertIn("clang --version", probe)
            self.assertIn("make --version", probe)
            self.assertNotIn("rustc", probe)
            self.assertIn(rebuild.REMOTE, checkout)
            self.assertTrue(build.endswith("linux-build.sh x86_64"))
            self.assertEqual(report["build_exit"], 0)


if __name__ == "__main__":
    unittest.main()
