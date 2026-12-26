"""Synthetic wait and readiness sequences. Never used as boot evidence."""
import unittest
from unittest.mock import patch

import probe


IMAGE = b"GLENDA:IMAGE slot=3 pid=47 kind=0 path=/uring detail=\n"


def trace(nr, a, b, rc, task=3):
    return f"GLENDA:TRACE t={task} a={nr} b={a:#x} c={b:#x} d={rc % 2**64:#x}\n".encode()


def setup(arch):
    mmap = 9 if arch == "x86_64" else 222
    return [IMAGE, trace(425, 4, 128, 5), trace(mmap, 0, 208, 4096), trace(mmap, 0, 256, 8192)]


def waits(arch):
    close, tgkill = (3, 234) if arch == "x86_64" else (57, 131)
    block = trace(1013, 426, 47, 0)
    send = trace(tgkill, 47, 47, 0, 4)
    handler = trace(1012, 10, 128, 64)
    done = trace(426, 5, 0, 0)
    return setup(arch) + [
        block, trace(426, 5, 1, 1, 4), done, block, send, handler,
        trace(426, 5, 1, 1), block, send, handler, done, trace(close, 5, 0, 0),
    ]


def notifications(arch):
    close, dup, unmap, poll, select, create, ctl, wait = (
        (3, 32, 11, 271, 270, 291, 233, 281) if arch == "x86_64" else
        (57, 23, 215, 73, 72, 20, 21, 22))

    def observe(nr, result):
        a, b = {poll: (64, 1), select: (7, 32), wait: (5, 48)}[nr]
        return trace(nr, a, b, result)

    def level(p, s, e):
        return [observe(poll, p), observe(select, s), observe(wait, e)]

    seq = setup(arch) + [trace(dup, 5, 0, 6), trace(close, 5, 0, 0),
                         trace(create, 0x80000, 0, 5), trace(ctl, 5, 1, 0)]
    seq += level(1, 1, 0) + level(0, 0, 0) + [trace(426, 6, 4, 4)]
    seq += level(1, 2, 1) + [observe(wait, 1)] + level(1, 1, 0)
    for nr in (poll, select, wait):
        seq += [trace(1013, nr, 47, 0), trace(426, 6, 1, 1, 4), observe(nr, 1)]
    seq += [trace(ctl, 5, 3, 0), observe(wait, 0)]
    seq += [trace(426, 6, 1, 1), observe(wait, 1), observe(wait, 0)] * 2
    seq += [observe(wait, 0), trace(unmap, 8192, 256, 0), observe(poll, 1), observe(wait, 1),
            trace(426, 6, 0, -14), trace(unmap, 4096, 208, 0), trace(close, 6, 0, 0),
            observe(poll, 1), observe(wait, 0), trace(close, 5, 0, 0)]
    return seq + [probe.NOTIFY_MARKER.encode() + b"\n"]


class WaitTrace(unittest.TestCase):
    def check_sequence(self, arch, seq, mutations):
        self.assertEqual(probe.evidence(arch, b"".join(seq))["blocked"], 3)
        for i in range(len(seq)):
            with self.subTest(arch=arch, deletion=i), self.assertRaises(RuntimeError):
                probe.evidence(arch, b"".join(seq[:i] + seq[i+1:]))
        for old, new in mutations:
            raw = b"".join(seq)
            self.assertIn(old, raw)
            with self.subTest(arch=arch, mutation=old), self.assertRaises(RuntimeError):
                probe.evidence(arch, raw.replace(old, new, 1))

    @patch.object(probe, "WAIT", True)
    def test_interruptions(self):
        for arch in probe.SUPPORTED:
            tgkill = 234 if arch == "x86_64" else 131
            submit = trace(426, 5, 1, 1)
            self.check_sequence(arch, waits(arch), [
                (trace(426, 5, 1, 1, 4), submit),
                (trace(tgkill, 47, 47, 0, 4), trace(tgkill, 47, 48, 0, 4)),
                (submit, trace(426, 5, 0, 0) + submit),
                (trace(1012, 10, 128, 64), trace(1012, 10, 0, 64)),
            ])

    @patch.object(probe, "NOTIFY", True)
    def test_shell_poll_after_marker(self):
        raw = b"".join(notifications("loongarch64"))
        # ash may already have started waiting for the next command.
        extra = trace(73, 256, 1, 0, 1) + trace(1013, 73, 1, 0, 1)
        self.assertEqual(probe.evidence("loongarch64", raw + extra)["blocked"], 3)
        for event in (trace(73, 256, 1, 0), trace(426, 6, 1, 1, 4), probe.NOTIFY_MARKER.encode()):
            with self.assertRaises(RuntimeError):
                probe.evidence("loongarch64", raw + event)

    @patch.object(probe, "NOTIFY", True)
    def test_readiness(self):
        for arch in probe.SUPPORTED:
            poll = 271 if arch == "x86_64" else 73
            block = trace(1013, poll, 47, 0)
            submit = trace(426, 6, 1, 1, 4)
            self.check_sequence(arch, notifications(arch), [
                (submit, trace(426, 6, 1, 1)),
                (block, trace(1013, poll, 48, 0)),
                (block + submit, submit + block),
                (trace(poll, 64, 1, 1), trace(poll, 64, 1, 0)),
                (trace(426, 6, 4, 4), trace(426, 5, 4, 4)),
                (trace(426, 6, 0, -14), trace(426, 6, 0, 0)),
            ])


if __name__ == "__main__":
    unittest.main()
