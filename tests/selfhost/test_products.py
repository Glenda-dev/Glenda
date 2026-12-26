"""Malformed kernel output and self-hosting provenance regression tests."""
from pathlib import Path
import struct
import json
from unittest.mock import patch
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
        if arch == "loongarch":
            with (self.root/".config").open("a") as stream:
                stream.write("CONFIG_MACH_LOONGSON64=y\nCONFIG_EFI=y\nCONFIG_EFI_STUB=y\n"
                             "# CONFIG_RELOCATABLE is not set\n")
            header[:2] = b"MZ"
            struct.pack_into("<QQQ", header, 8, 0x200300, 4096, 0x200000)
            struct.pack_into("<II", header, 56, 0x818223CD, 64)
            struct.pack_into("<4sH", header, 64, b"PE\0\0", 0x6264)
            struct.pack_into("<H", header, 88, 0x20B)
            struct.pack_into("<I", header, 104, 512)
            struct.pack_into("<H", header, 156, 10)
            va = 0x9000000000200300
            struct.pack_into("<Q", elf, 24, va)
            struct.pack_into("<II6Q", elf, 64, 1, 5, 120, va, 0x200300, 64, 4096, 8)
            elf[120:] = header[768:832]
            (self.root/"vmlinux").write_bytes(elf)
        elif arch == "arm64":
            header[56:60] = b"ARM\x64"
        elif arch == "riscv":
            with (self.root/".config").open("a") as stream:
                stream.write("CONFIG_ARCH_RV64I=y\nCONFIG_MMU=y\nCONFIG_RISCV_SBI=y\n")
            struct.pack_into("<QQQI", header, 8, 0x200000, 4096, 0, 2)
            header[48:60] = b"RISCV\0\0\0RSC\x05"
            # Follow the executable segment with a second program header.
            struct.pack_into("<H", elf, 56, 2)
            struct.pack_into("<Q", elf, 72, 176)
            struct.pack_into("<Q", elf, 96, 64)
            elf[120:] = bytes(56) + header[:64]
            (self.root/"vmlinux").write_bytes(elf)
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

    def test_loongarch_header_and_entry(self):
        image = self.sample("loongarch")
        data = image.read_bytes()
        for i in (0, 8, 17, 24, 56, 60, 64, 68, 88, 106, 156, 768):
            bad = bytearray(data)
            bad[i] ^= 16 if i == 17 else 1
            image.write_bytes(bad)
            with self.assertRaises(ValueError, msg=str(i)):
                product.verify(self.root, "loongarch")
        image.write_bytes(data)
        with (self.root/".config").open("a") as out:
            out.write("CONFIG_RELOCATABLE=y\n")
        with self.assertRaises(ValueError):
            product.verify(self.root, "loongarch")

    def test_riscv_header_and_config(self):
        image = self.sample("riscv")
        original = image.read_bytes()
        for offset in (0, 8, 17, 24, 32, 48, 56):
            header = bytearray(original)
            header[offset] ^= 0x10
            image.write_bytes(header)
            with self.subTest(offset=offset), self.assertRaises(ValueError):
                product.verify(self.root, "riscv")
        image.write_bytes(original)
        cfg = self.root/".config"
        cfg.write_text(cfg.read_text().replace("CONFIG_MMU=y", "CONFIG_RISCV_M_MODE=y"))
        with self.assertRaisesRegex(ValueError, "configuration"):
            product.verify(self.root, "riscv")

    def test_riscv_export_replay(self):
        import evidence
        self.sample("riscv")
        sums = product.checksums(product.verify(self.root, "riscv"))
        (self.root/"SHA256SUMS").write_bytes(sums)
        (self.root/".source-sha256").write_text(evidence.linux.SHA256+"\n")
        (self.root/"build.log").write_bytes((evidence.linux.ARCHIVE+": OK\n").encode()+sums)

        def export(disk, folder, source, name):
            self.assertEqual(source, "/opt/work/" + ("linux-6.12" if name == ".source-sha256"
                                                     else "linux-out/riscv"))
            (folder/name).parent.mkdir(parents=True, exist_ok=True)
            (folder/name).write_bytes((self.root/name).read_bytes())

        with patch.object(evidence.rebuild, "export_file", side_effect=export):
            record = evidence.rebuild.extract_linux(None, self.root, "riscv64")
        (self.root/"product.json").write_text(json.dumps(record))
        replay = evidence.linux_output(self.root, dict(arch="riscv64"))
        self.assertEqual(replay, dict(record, version="6.12"))
        self.assertEqual(replay["machine"], 243)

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
