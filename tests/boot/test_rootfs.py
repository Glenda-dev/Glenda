"""Offline checks of the distribution-neutral boot evidence."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import rootfs


class RootfsTests(unittest.TestCase):
    def test_mount_and_shutdown_order(self):
        boot = (b"GLENDA:ROOT_DEVICE bytes=268435456\r\nGLENDA:JOURNAL status=0\r\n"
                b"GLENDA:MOUNT root=2\r\nGLENDA:ROOT_AUTHORIZED epoch=1\r\n"
                b"GLENDA:FLUSH status=0\r\n")
        flush = b"GLENDA:FLUSH status=0\n"
        end = b"GLENDA:ENVIRONMENT_REAPED\n"
        raw = boot + flush + end
        rootfs.verify(raw, 256 << 20, len(boot))
        for bad in (boot + end, raw + end, raw.replace(b"epoch=1", b"epoch=10"),
                    raw.replace(b"JOURNAL status=0", b"JOURNAL status=1"),
                    raw.replace(b"MOUNT root=2", b"MOUNT root=3"),
                    boot + b"GLENDA:FAULT\n" + flush + end,
                    boot + b"GLENDA:FLUSH status=-110\n" + flush + end):
            with self.assertRaises(RuntimeError):
                rootfs.verify(bad, 256 << 20, len(boot))
        with self.assertRaises(RuntimeError):
            rootfs.verify(raw, 512 << 20, len(boot))


if __name__ == "__main__":
    unittest.main()
