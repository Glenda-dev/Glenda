"""Wrong Linux image identities and out-of-order initialization stops must fail."""
import hashlib
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import linux_entry as entry


class EntryTests(unittest.TestCase):
    def setUp(self):
        self.symbols = ("0000000000001000 T start_kernel\n0000000000002000 t rest_init\n"
                        "0000000000003000 t kernel_init\n")
        self.lines = [b"LINUX_STEP start_kernel 0x1000", b"LINUX_STEP rest_init 0x2000",
                      b"LINUX_STEP kernel_init 0x3000"]

    def test_exact_pc_sequence(self):
        records = entry.addresses(self.symbols)
        self.assertEqual(entry.check_trace(b"\n".join(self.lines), records),
                         [line.decode() for line in self.lines])
        for bad in (self.lines[:2], self.lines[::-1], self.lines + self.lines[:1],
                    self.lines[:2] + [b"LINUX_STEP kernel_init 0x3004"]):
            with self.assertRaises(ValueError):
                entry.check_trace(b"\n".join(bad), records)

    def test_ambiguous_or_invalid_symbols(self):
        for bad in (self.symbols * 2, self.symbols.replace(" T ", " B "),
                    self.symbols.replace("3000", "2000"), self.symbols.replace("1000", "1002")):
            with self.assertRaises(ValueError):
                entry.addresses(bad)

    def test_platforms_and_alignment(self):
        for arch, target in entry.product.GUEST_ARCH.items():
            with tempfile.TemporaryDirectory() as tmp:
                folder = Path(tmp)
                (folder/"vars").write_bytes(b"firmware variables")
                with patch.object(entry, "firmware_paths", return_value=(folder/"code", folder/"vars")):
                    args = entry.command(Path("export"), target, folder/"socket")
                if target == "loongarch":
                    self.assertEqual(args.count("-drive"), 2)
                    self.assertIn("if=pflash,format=raw,readonly=on,file="+str(folder/"code"), args)
                    self.assertEqual((folder/"linux-vars.fd").read_bytes(), b"firmware variables")
                    self.assertIn("if=pflash,format=raw,file="+str(folder/"linux-vars.fd"), args)
                else:
                    self.assertNotIn("-drive", args)
            self.assertEqual(Path(args[0]).name, "qemu-system-"+arch)
            self.assertEqual(args[-1], Path("export")/entry.product.TARGETS[target][1])
            for flag, value in (("-accel", "tcg"), ("-nic", "none"), ("-smp", "1"), ("-m", "512")):
                self.assertEqual(args[args.index(flag)+1], value)
            self.assertFalse({"-initrd", "-netdev"} & set(args))
        half = self.symbols.replace("1000", "1002")
        odd = self.symbols.replace("1000", "1001")
        self.assertEqual(entry.addresses(half, "riscv")["start_kernel"], 0x1002)
        self.assertEqual(entry.addresses(odd, "x86_64")["start_kernel"], 0x1001)
        with self.assertRaises(ValueError):
            entry.addresses(odd, "riscv")

    def test_authenticate_all_artifacts_before_launch(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(entry.product, "verify") as verify:
            root = Path(tmp)
            verify.return_value = dict(sha256={"vmlinux": "a"*64, ".config": "b"*64, "Image": "c"*64})
            (root/".config").write_text("# CONFIG_RANDOMIZE_BASE is not set\n")
            content = entry.product.checksums(verify.return_value)
            sums = root/"SHA256SUMS"
            sums.write_bytes(content)
            anchor = hashlib.sha256(content).hexdigest()
            self.assertEqual(entry.inputs(root, anchor), verify.return_value)
            with self.assertRaises(ValueError):
                entry.inputs(root, "c"*64)
            sums.write_bytes(content + b"\n")
            with self.assertRaises(ValueError):
                entry.inputs(root, anchor)
            sums.write_bytes(content)
            (root/".config").write_text("# CONFIG_RELOCATABLE is not set\n")
            self.assertEqual(entry.inputs(root, anchor, "x86_64"), verify.return_value)
            with self.assertRaises(ValueError):
                entry.inputs(root, anchor, "riscv")
            (root/".config").write_text("# CONFIG_RELOCATABLE is not set\nCONFIG_RANDOMIZE_BASE=y\n")
            with self.assertRaises(ValueError):
                entry.inputs(root, anchor, "x86_64")
            with self.assertRaises(ValueError):
                entry.inputs(root, anchor)
