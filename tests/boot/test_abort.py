"""Exercise the memory and block admission checks without booting a VM."""
from pathlib import Path
import tempfile
import unittest

import abort


class ArenaTests(unittest.TestCase):
    def test_supported_device_requires_memory(self):
        reason = "GLENDA:FAIL resident arena capacity"
        trace = [
            "GLENDA:PARTITION epoch=7 roles=0x1fffffe",
            "GLENDA:DEVICE role=6 virtio=2 version=2",
            "GLENDA:DEVICE role=19 virtio=1 version=2",
            "GLENDA:ROOT_DEVICE bytes=4294967296",
            "GLENDA:BOOT_ABORTED epoch=7 bytes=132120576",
            reason,
        ]
        with tempfile.TemporaryDirectory() as tmp:
            disk = Path(tmp) / "disk"
            disk.write_bytes(b"base")
            abort.mutate(disk, "arena")
            self.assertEqual(disk.stat().st_size, 4 << 30)
            with disk.open("rb") as f:
                self.assertEqual(f.read(4), b"base")
            log = Path(tmp) / "serial.log"
            raw = "\r\n".join(trace)
            log.write_text(raw)
            self.assertEqual(abort.verify(log, "arena", reason), trace)
            for bad in (raw.replace("4294967296", "134217728"),
                        raw.replace("epoch=7 bytes", "epoch=8 bytes"),
                        raw.replace(reason, "GLENDA:FAIL root device capacity"),
                        raw + "\nGLENDA:MOUNT", raw + "\n" + trace[-2]):
                log.write_text(bad)
                with self.assertRaises(RuntimeError):
                    abort.verify(log, "arena", reason)


if __name__ == "__main__":
    unittest.main()
