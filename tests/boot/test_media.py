"""Offline media matrix checks. No QEMU or provisioned ESP is required."""

import hashlib
import json
import os
from pathlib import Path
import struct
import tempfile
import unittest
from unittest.mock import patch

import media


class MediaArchitectures(unittest.TestCase):
    def setUp(self):
        env = patch.dict(os.environ)
        env.start()
        self.addCleanup(env.stop)
        os.environ.pop("GLENDA_TEST_ARCHES", None)
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.image = Path(tmp.name)
        self.files = {}
        reader = patch.object(media, "read", side_effect=lambda disk, name: self.files[name])
        reader.start()
        self.addCleanup(reader.stop)

    def stage(self, *arches):
        slices = {}
        fat = bytearray(4096 * (1 + len(arches)))
        struct.pack_into("<IHBB", fat, 0, 0x1F0E70FA, 1, len(arches), 0)
        for i, arch in enumerate(arches):
            machine, loader, *_ = media.PLATFORMS[arch]
            offset = 4096 * (1 + i)
            struct.pack_into("<HBBBBHQQ", fat, 8 + 24 * i, machine, 0, 0, 2, 1, 0, offset, 4096)
            fat[offset] = machine
            self.files["EFI/BOOT/" + loader] = loader.encode()
            slices[arch] = dict(machine=machine, loader=loader,
                                kernel_sha256=hashlib.sha256(fat[offset:offset + 4096]).hexdigest(),
                                loader_sha256=hashlib.sha256(loader.encode()).hexdigest())
        self.files["Glenda/kernel.fatelf"] = fat
        (self.image / "slices.json").write_text(json.dumps(slices, sort_keys=True))

    def test_legacy_and_three_slice_images(self):
        for arches in (["aarch64", "riscv64"], ["x86_64", "aarch64", "riscv64"]):
            with self.subTest(arches=arches):
                self.stage(*arches)
                self.assertEqual(media.media_arches(self.image), arches)

    def test_legacy_pair_is_required(self):
        for arches in (["aarch64"], ["x86_64", "riscv64"], ["x86_64", "aarch64"]):
            with self.subTest(arches=arches):
                self.stage(*arches)
                with self.assertRaises(RuntimeError):
                    media.media_arches(self.image)

    def test_requested_third_slice_cannot_be_dropped(self):
        self.stage("aarch64", "riscv64")
        os.environ["GLENDA_TEST_ARCHES"] = "riscv64 aarch64 x86_64"
        with self.assertRaises(RuntimeError):
            media.media_arches(self.image)

    def test_stale_manifest_or_payload_rejected(self):
        self.stage("x86_64", "aarch64", "riscv64")
        data = self.files["Glenda/kernel.fatelf"]
        for offset in (6, 8, 16, 4096):
            with self.subTest(offset=offset):
                data[offset] ^= 1
                with self.assertRaises(RuntimeError):
                    media.media_arches(self.image)
                data[offset] ^= 1
        self.files["EFI/BOOT/BOOTX64.EFI"] = b"corrupt"
        with self.assertRaises(RuntimeError):
            media.media_arches(self.image)


class RootlessEvidence(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.log = Path(tmp.name) / "boot.log"

    def test_rejections_stop_at_the_correct_stage(self):
        for label, _, expected in media.REJECTIONS:
            entry = b"GLENDA:ENTRY\n"
            good = (entry if label == "approval" else b"") + expected
            self.log.write_bytes(good)
            media.check_rejected(self.log, label, expected)
            for bad in (entry, good + expected, good + b"\nGLENDA:PASS",
                        good + b"\nGLENDA:MODULE execution",
                        expected if label == "approval" else entry + expected):
                self.log.write_bytes(bad)
                with self.assertRaises(RuntimeError):
                    media.check_rejected(self.log, label, expected)

    def test_fallback_has_one_root_and_no_secondary_or_data_disk(self):
        root = "root=0xf000 direct_bytes=4096 cpus=1"
        lines = [root, media.USER_CALL, media.USER_SHORT, "GLENDA:USER_REPLY",
                 "GLENDA:USER_CANCEL", "GLENDA:USER", "GLENDA:PASS"]
        self.log.write_text("\n".join(lines))
        media.check_rootless("riscv64", 1, self.log)
        for prefix in (root, "online=4 boot_hwid=0", "GLENDA:SMP", "GLENDA:BLOCK_READ 1",
                       "GLENDA:CALL_REMOTE peers=1 immediate=1 deferred=1"):
            self.log.write_text("\n".join([prefix] + lines))
            with self.assertRaises(RuntimeError):
                media.check_rootless("riscv64", 1, self.log)


if __name__ == "__main__":
    unittest.main()
