"""Synthetic syscall traces only. No guest or private fixtures."""
import unittest

from probe import SUPPORTED, evidence


def trace(arch):
    rows = [b"GLENDA:IMAGE slot=2 pid=42 kind=0 path=/uring detail=\n"]

    def call(nr, a, b, rc):
        rows.append(f"GLENDA:TRACE t=2 a={nr} b={a:#x} c={b:#x} d={rc % 2**64:#x}\n".encode())

    def enter(count, result, fd=3):
        call(426, fd, count, result)

    for n, address, result in ((0, 123, -22), (4, 123, -22), (4, 0, -14), (4, 123, 3)):
        call(425, n, address, result)
    enter(0, -9, 0xffffffff)
    enter(0, -22)
    call(427, 3, 1, -38)
    for address in (0x2000, 0x4000):
        call(9 if arch == "x86_64" else 222, 0, 256, address)
    enter(0, 0)
    for _ in range(5):
        enter(4, 4)
        enter(0, 0)
    for count in [1, 1, 1, 1, 2, 1, 4, 3]:
        enter(count, count)
    enter(2, 1)
    enter(1, -16)
    enter(1, 1)
    for fd in (3, 4):
        if fd == 4:
            enter(1, 1, fd)
        call(3 if arch == "x86_64" else 57, fd, 0, 0)
        enter(0, -9, fd)
    return b"".join(rows)


class Trace(unittest.TestCase):
    def test_supported_arches(self):
        for arch in SUPPORTED:
            self.assertEqual(evidence(arch, trace(arch)),
                             dict(io_uring_setup=4, io_uring_enter=27, io_uring_register=1, submitted=37))

    def test_mutations(self):
        raw = trace("aarch64")
        for before, after in ((b"path=/uring", b"path=/fake"), (b"t=2 a=426", b"t=3 a=426"),
                              (b"a=427", b"a=424"), (b"a=222", b"a=221"),
                              (b"a=57", b"a=58"), (b"c=0x2 d=0x1", b"c=0x2 d=0x2"),
                              (b"0xffffffffffffffda", b"0xffffffffffffffea")):
            with self.subTest(before=before), self.assertRaises(RuntimeError):
                evidence("aarch64", raw.replace(before, after, 1))


if __name__ == "__main__":
    unittest.main()
