"""Portable bundle checks against the two archived public summaries."""
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT/"tools/alpine"))
import try_glenda
from qemu_platform import devices, firmware, firmware_paths, kernel_args, terminal_serial


class KernelArguments(unittest.TestCase):
    def test_prepared_loongarch_pair_in_portable_directory(self):
        with tempfile.TemporaryDirectory() as td, patch.dict(os.environ, {}, clear=True), \
                patch("qemu_platform._HERE", Path(td)), patch("qemu_platform._IN_TREE", False):
            fw = Path(td) / "firmware/loongarch64"
            fw.mkdir(parents=True)
            pair = fw / "QEMU_EFI.fd", fw / "QEMU_VARS.fd"
            for path in pair:
                path.touch()
            self.assertEqual(firmware_paths("loongarch64"), pair)
            with patch.dict(os.environ, {"GLENDA_EDK2": "/custom"}), \
                    patch("qemu_platform.EDK", Path("/custom")):
                self.assertEqual(firmware_paths("loongarch64"),
                                 tuple(Path("/custom/loongarch64") / p.name for p in pair))

    def test_fw_cfg_and_init(self):
        self.assertEqual(kernel_args(), [])
        args = kernel_args("console=ttyS0,115200n8 root=/dev/vda x=1,2", verbose=True, shell=True)
        self.assertEqual(args, ["-fw_cfg", "name=opt/glenda/cmdline,string=console=ttyS0,,115200n8 "
                                "root=/dev/vda x=1,,2 -v init=/bin/sh"])
        self.assertEqual(kernel_args("x" * 1023)[0], "-fw_cfg")
        for invalid in ("x" * 1024, "x\n", "中文", "init=.", "init=/", "init=//bin/sh",
                        "init=/bin/../sh", "init=/bin/sh init=/sbin/init", "init=/" + "x" * 255,
                        "console=tty0", "loglevel=unknown", "glenda.log=debug", "root=/dev/vdb"):
            with self.subTest(invalid=invalid), self.assertRaises(RuntimeError):
                kernel_args(invalid)
        with self.assertRaises(RuntimeError):
            kernel_args("init=/sbin/init", shell=True)
        with self.assertRaises(RuntimeError):
            kernel_args("x" * 1022, verbose=True)


class Bundle(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name)
        docs = ROOT/"docs/implementation"
        shutil.copyfile(docs/"alpine-results.json", self.path/"main-public.json")
        shutil.copyfile(docs/"alpine-supplement.json", self.path/"supplement-public.json")

    def test_authentic_summaries(self):
        self.assertEqual(try_glenda.summaries(self.path)["status"], "pass")

    def test_cpu_routes_keep_disposable_disks(self):
        boot = self.path / "glenda.img"
        boot.write_bytes(b"fixture")
        sha = try_glenda.sha(boot)
        for arch in try_glenda.PLATFORMS:
            root = self.path / (arch + ".ext4")
            root.write_bytes(b"fixture")
            (self.path / "firmware.json").write_text(json.dumps({
                arch: dict(firmware=sha, variables=sha, emulator="QEMU")
            }))
            report = dict(image=sha, results={arch: dict(root=sha)}, alpine="test")
            with (patch.object(try_glenda, "BASE", self.path),
                  patch.object(try_glenda, "summaries", return_value=report),
                  patch.object(try_glenda, "firmware_paths", return_value=(boot, boot)),
                  patch("qemu_platform.firmware_paths", return_value=(boot, boot)),
                  patch.object(try_glenda.sp, "check_output", return_value="QEMU"),
                  patch.object(try_glenda.sp, "run") as launch,
                  patch("builtins.print")):
                launch.return_value.returncode = 0
                counts = (None, 1, 2, 3, 4, 8, 16, 31, 32, 48, 64)
                for count in counts:
                    options = {} if count is None else {"cpus": count}
                    self.assertEqual(try_glenda.launch(arch, False, shell=True, **options), 0)
                    argv = launch.call_args.args[0]
                    self.assertEqual(argv.count("-smp"), 1)
                    self.assertEqual(argv[argv.index("-smp") + 1], str(count or 4))
                    self.assertNotIn(str(root), " ".join(map(str, argv)))
                for invalid in (0, 65, -1, True, "4", 1.0):
                    with self.assertRaisesRegex(RuntimeError, "CPU count"):
                        try_glenda.launch(arch, False, cpus=invalid)
                self.assertEqual(launch.call_count, len(counts))
                self.assertEqual(try_glenda.sha(root), sha)

    def test_shell_and_ssh_conflict(self):
        with self.assertRaisesRegex(RuntimeError, "--shell"):
            try_glenda.launch("x86_64", False, shell=True, ssh_command="true")

    def test_interactive_uart(self):
        cmd = ["qemu", "-serial", "stdio", "-monitor", "none"]
        self.assertEqual(terminal_serial(cmd),
                         ["qemu", "-chardev", "stdio,id=glenda-console,signal=off",
                          "-serial", "chardev:glenda-console", "-monitor", "none"])
        self.assertEqual(cmd[2], "stdio")
        with self.assertRaisesRegex(RuntimeError, "stdio serial"):
            terminal_serial(["qemu", "-serial", "null"])

    def test_modified_summary(self):
        path = self.path/"main-public.json"
        path.write_bytes(path.read_bytes()+b"\n")
        with self.assertRaisesRegex(RuntimeError, "mismatched"):
            try_glenda.summaries(self.path)

    def test_missing_supplement_or_mixed_image(self):
        path = self.path/"supplement-public.json"
        old = json.loads(path.read_bytes())
        for field, value in (("image", "0"*64), ("boot_count", 10), ("status", "fail")):
            path.write_text(json.dumps(old | {field:value}))
            with self.assertRaisesRegex(RuntimeError, "mismatched"):
                try_glenda.summaries(self.path)

    def test_pci_and_acceleration(self):
        template = self.path/"vars.fd"
        template.write_bytes(b"firmware")
        with patch("qemu_platform.firmware_paths", return_value=("code.fd", template)):
            for acceleration, cpu in (("tcg", "max"), ("kvm", "host")):
                with patch.dict(os.environ, GLENDA_X86_ACCEL=acceleration):
                    args = firmware("x86_64", "a,b.img", self.path, 1) + devices("x86_64", "r,w")
                    self.assertEqual(args[args.index("-cpu")+1], cpu)
                    self.assertEqual(args[args.index("-accel")+1], acceleration)
                    self.assertTrue(any("file=a,,b.img" in arg for arg in args))
                    self.assertTrue(any("file=r,,w" in arg for arg in args))
                    self.assertTrue(all("disable-legacy=on" in arg for arg in args if "-pci," in arg))
            with patch.dict(os.environ, GLENDA_X86_ACCEL="auto"):
                with self.assertRaisesRegex(RuntimeError, "invalid AMD64"):
                    firmware("x86_64", "boot.img", self.path, 1)


if __name__ == "__main__":
    unittest.main()
