"""Keep guest-side apk validation specific to the requested build."""
from contextlib import redirect_stdout
from io import StringIO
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
    import rebuild
finally:
    sys.path[:] = before


class BuildTools(unittest.TestCase):
    @staticmethod
    def guest(tools):
        guest = MagicMock()
        output = "".join(f"({i}/{len(tools)}) Installing {name} (1-r0)\n"
                         for i, name in enumerate(tools, 1)) + "OK: installed\n"
        guest.command.return_value = (0, output)
        return guest

    def test_installs_and_requires_guest_packages(self):
        for workload, tools in rebuild.BUILD_TOOLS.items():
            with self.subTest(workload=workload):
                guest = self.guest(tools)
                rebuild.install(guest, "riscv64", False, workload)
                calls = [c.args[0] for c in guest.command.call_args_list]
                self.assertIn(rebuild.APK, calls)
                self.assertTrue(calls[1].startswith("apk verify "))
                self.assertEqual(calls[-1], "apk info -e " + " ".join(tools) + " && sync")
                with self.assertRaisesRegex(RuntimeError, "missing in-guest"):
                    rebuild.install(self.guest(tools[:-1]), "riscv64", False, workload)
                rebuild.install(self.guest([]), "riscv64", True, workload)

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
