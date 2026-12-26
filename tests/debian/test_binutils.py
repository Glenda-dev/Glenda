"""Host checks for the Debian binutils replay. No VM or download."""
import importlib.util
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("debian_binutils", Path(__file__).with_name("binutils.py"))
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)


class BinutilsTests(unittest.TestCase):
    def test_two_boot_sequence(self):
        for phase in ("A", "B"):
            commands = list(probe.steps(phase, "aarch64", {"inputs.sha256": "a"*64}))
            names = [step[0] for step in commands]
            self.assertEqual(names[0], "inputs")
            self.assertEqual(names[-2:], ["outputs", "sync"])
            self.assertEqual("install" in names, phase == "A")
            self.assertEqual("reboot" in names, phase == "B")
            self.assertIn("packages", names)
            self.assertTrue(all(code == 0 for _, _, _, code in commands))

    def test_reject_changed_artifact(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            (folder/"serial.log").write_bytes(b"")
            (folder/"input.json").write_text("[]")
            (folder/"original").write_bytes(b"changed")
            commands = list(probe.steps("B", "x86_64", {"inputs.sha256": "a"*64}))
            expected = probe.sha(b"original") + "  original"
            with patch.object(probe.c, "command_interval") as interval:
                interval.return_value = ("\nDT_BEGIN\n"+expected, interval)
                interval.start.return_value = 999
                with self.assertRaisesRegex(RuntimeError, "guest digest"):
                    probe.outputs(folder, "x86_64", commands)


if __name__ == "__main__":
    unittest.main()
