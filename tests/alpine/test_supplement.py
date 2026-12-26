"""Offline supplement replay tests, independent of QEMU and retained reports."""
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
import json
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import supplement as replay


class SupplementTests(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)/"private"
        self.root.mkdir()
        self.public = self.root.parent/"public.json"
        self.hash = "a"*64
        self.report = dict(status="pass", boot_count=42, offline_signature_recheck=True,
                           physical="not-run", platform="QEMU TCG virt / modern virtio-mmio",
                           commit="a"*40, modified=False, service_bindings=27, resident_modules=24,
                           acceptance_sha256=self.hash, evidence_sha256=self.hash, product_sha256=self.hash,
                           worktree_sha256=self.hash, image=self.hash, manifest=self.hash,
                           binding_sha256=self.hash, results={})
        for arch in replay.ARCHES:
            tests = {name:dict(status="pass", boots=count, sha256=self.hash)
                     for name, count in replay.BOOT_COUNT.items()}
            self.report["results"][arch] = dict(root=self.hash, tests=tests)

    def test_main_identity_and_coverage(self):
        def verify(changes, pin=None):
            self.public.write_text(json.dumps(self.report | changes))
            return replay.main_report(self.public, pin)

        verify({})
        anchor = replay.digest(self.public)
        self.assertEqual(verify({}, anchor), (self.report, anchor))
        with self.assertRaises(ValueError):
            verify(dict(modified=True), anchor)
        for changes in (dict(status="changed-source"), dict(boot_count=41), dict(live=False),
                        dict(same_revision=False), dict(physical="pass"), dict(results={}),
                        dict(offline_signature_recheck=False), dict(manifest="x"*64)):
            with self.subTest(changes=changes), self.assertRaises(ValueError):
                verify(changes)
        self.report["results"]["riscv64"]["tests"]["N2"]["status"] = "pending"
        with self.assertRaises(ValueError):
            verify({})

    def test_three_architectures_require_full_coverage(self):
        self.report["results"]["x86_64"] = self.report["results"]["aarch64"]
        self.report["platform"] = replay.platform_for(self.report["results"])
        self.public.write_text(json.dumps(self.report))
        with self.assertRaises(ValueError):
            replay.main_report(self.public, None)
        self.report["boot_count"] = 63
        self.public.write_text(json.dumps(self.report))
        replay.main_report(self.public, None)
        self.report["results"]["x86_64"]["tests"]["N1"]["boots"] -= 1
        self.public.write_text(json.dumps(self.report))
        with self.assertRaises(ValueError):
            replay.main_report(self.public, None)

    def test_loongarch_requires_its_own_boot_count_and_platform(self):
        results = self.report["results"]
        for arch in ("x86_64", "loongarch64"):
            results[arch] = results["aarch64"]
        self.report["boot_count"] = 84
        self.public.write_text(json.dumps(self.report))
        with self.assertRaises(ValueError):
            replay.main_report(self.public, None)
        self.report["platform"] = replay.platform_for(results)
        self.public.write_text(json.dumps(self.report))
        replay.main_report(self.public, None)
        self.report["boot_count"] = 63
        self.public.write_text(json.dumps(self.report))
        with self.assertRaises(ValueError):
            replay.main_report(self.public, None)

    def test_transcript_identity_and_corruption(self):
        path = self.root/"context/aarch64/run"
        path.mkdir(parents=True)
        serial = path/"serial.log"
        serial.write_bytes(b"GLENDA:ENTRY\r\n")
        (path/"console.log").write_bytes(replay.clean(serial.read_bytes()))
        launch = dict(arch="aarch64", uefi="BOOTAA64.EFI", image=self.hash, manifest=self.hash,
                      layer=self.hash, command=["qemu-system-aarch64",
                      "if=pflash,format=raw,file=/old/context/aarch64/run/aarch64-vars.fd"])
        end = dict(returncode=0, seconds=1, serial=replay.digest(serial), layer=self.hash)

        def verify(first, last):
            (path/"launch.json").write_text(json.dumps(launch | first))
            (path/"result.json").write_text(json.dumps(end | last))
            return replay.transcript(self.root, path, "aarch64", self.hash, self.hash, 0)

        self.assertEqual(verify({}, {})[-1], "/old")
        for first, last in ((dict(arch="riscv64"), {}), (dict(image="b"*64), {}),
                            (dict(manifest="b"*64), {}), ({}, dict(returncode=False)),
                            ({}, dict(seconds=float("inf"))), ({}, dict(serial="b"*64))):
            with self.subTest(first=first, last=last), self.assertRaises(ValueError):
                verify(first, last)
        serial.write_bytes(b"GLENDA:ENTRY\r\nchanged")
        for last in ({}, dict(serial=replay.digest(serial))):
            with self.assertRaises(ValueError):
                verify({}, last)

    def test_probe_requires_matching_exit_and_fault_order(self):
        command = r"""/vmprobe; printf '\n%s=%s\n' G_1234567890 "$?" """.rstrip()+"\n"
        faults = "".join(f"GLENDA:FAULT slot=3 addr=0x123 write={write} execute={execute}\n"
                         for write, execute in [("false","true"), ("true","false"),
                                                ("false","false"), ("false","false")])
        text = command+"GLENDA_TRANSLATION_ADDRESS 0x123\n"+faults+"GLENDA_TRANSLATION_PASS\nG_1234567890=0\n"
        (self.root/"input.json").write_text(json.dumps([
            dict(data=command, offset=0), dict(data="exit 0\n", offset=len(text))]))
        data = (text+"exit 0\nGLENDA:ENVIRONMENT_REAPED\n").encode()
        replay.probe(self.root, "translation", data)
        for old, new in ((b"=0\n", b"=1\n"), (b"addr=0x123", b"addr=0x124"),
                         (b"execute=true", b"execute=nope"), (b"PASS", b"FAIL")):
            with self.subTest(old=old), self.assertRaises(ValueError):
                replay.probe(self.root, "translation", data.replace(old, new, 1))

    def test_cli_redaction_and_output_safety(self):
        def run(*args):
            out, err = StringIO(), StringIO()
            argv = ["supplement.py", str(self.root), str(self.public), *map(str, args)]
            with patch.object(sys, "argv", argv), redirect_stdout(out), redirect_stderr(err):
                try:
                    replay.main()
                except SystemExit as exc:
                    self.assertEqual(exc.code, 1)
                    self.assertEqual(out.getvalue(), "")
                    self.assertNotIn("private", err.getvalue())
                    self.assertNotIn(str(self.root.parent), err.getvalue())
                    return None
            return out.getvalue()

        with patch.object(replay, "audit", side_effect=RuntimeError("private password")):
            self.assertIsNone(run())
        with patch.object(replay, "audit", return_value={"status":"pass"}):
            self.assertEqual(json.loads(run()), {"status":"pass"})
            inside = self.root/"out"
            self.assertIsNone(run("--output", inside))
            self.assertFalse(inside.exists())
            output = self.root.parent/"out"
            self.assertEqual(run("--output", output), "")
            self.assertEqual(json.loads(output.read_bytes()), {"status":"pass"})
            output.write_text("private")
            self.assertIsNone(run("--output", output))
            self.assertEqual(output.read_text(), "private")


if __name__ == "__main__":
    unittest.main()
