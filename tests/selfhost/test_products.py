"""Malformed kernel output and self-hosting provenance regression tests."""
from pathlib import Path
import struct
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[2]/"tools/selfhost"))
import linux_product as product


class LinuxProduct(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.root = Path(directory.name)

    def sample(self, arch):
        # Minimal file-backed executable segment. Exercise both physical and
        # virtual entry conventions without needing a kernel checkout.
        machine, name = product.TARGETS[arch]
        va, pa = 0xffff800080000000, 0x1000000
        elf = bytearray(128)
        elf[:7] = b"\x7fELF\x02\x01\x01"
        struct.pack_into("<HHIQQ", elf, 16, 2, machine, 1, pa if machine == 62 else va, 64)
        struct.pack_into("<HH", elf, 54, 56, 1)
        struct.pack_into("<II6Q", elf, 64, 1, 5, 120, va, pa, 8, 4096, 8)
        (self.root/"vmlinux").write_bytes(elf)
        (self.root/".config").write_text(
            f"# Linux/{arch} 6.12.0 Kernel Configuration\nCONFIG_64BIT=y\nCONFIG_{arch.upper()}=y\n")
        image = self.root/name
        image.parent.mkdir(parents=True)
        header = bytearray(1025)
        if arch == "arm64":
            header[56:60] = b"ARM\x64"
        else:
            header[510:512], header[514:518], header[566] = b"\x55\xaa", b"HdrS", 1
        image.write_bytes(header)
        return image

    def test_targets_and_checksums(self):
        for arch in product.TARGETS:
            with self.subTest(arch=arch):
                image = self.sample(arch)
                record = product.verify(self.root, arch)
                self.assertEqual(record["machine"], product.TARGETS[arch][0])
                self.assertEqual(tuple(record["sha256"]), product.artifacts(arch))
                self.assertEqual(len(product.checksums(record).splitlines()), 3)
                image.write_bytes(bytes(1025))
                with self.assertRaisesRegex(ValueError, "invalid"):
                    product.verify(self.root, arch)

    def test_wrong_machine_bounds_permissions_and_entry(self):
        self.sample("arm64")
        path = self.root/"vmlinux"
        original = path.read_bytes()
        for offset, fmt, value in ((18, "<H", 62), (32, "<Q", 96), (68, "<I", 4),
                                   (24, "<Q", 0xffff800080000008), (96, "<Q", 9)):
            with self.subTest(offset=offset):
                elf = bytearray(original)
                struct.pack_into(fmt, elf, offset, value)
                path.write_bytes(elf)
                with self.assertRaises(ValueError):
                    product.verify(self.root, "arm64")

    def test_config_and_symlinks(self):
        self.sample("x86_64")
        config = self.root/".config"
        config.write_text("CONFIG_X86_64=y\n")
        with self.assertRaisesRegex(ValueError, "configuration"):
            product.verify(self.root, "x86_64")
        config.unlink()
        config.symlink_to("vmlinux")
        with self.assertRaisesRegex(ValueError, "invalid Linux output"):
            product.verify(self.root, "x86_64")


if __name__ == "__main__":
    unittest.main()
