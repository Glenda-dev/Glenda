"""Offline checks for KHI Idle terminal records. No simulated boot results."""
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check


class Idle(unittest.TestCase):
    def test_order_and_progress(self):
        outcomes = ["deadline", "event", "recall"]
        log = b"".join(
            f"GLENDA:KHI idle outcome={reason} registered=1 slept=1 original={max(i-1,0)} settled={i}\n".encode()
            for i,reason in enumerate(outcomes))
        log += b"XNU Mach: Idle stale IPI finite masked timer recall no self-wake\n"
        log += b"XNU Mach: Idle recall full=32 slow=64 untouched drained=32\n"
        self.assertEqual(check.idle_sample(log, True), outcomes)
        for bad in (log + log, log.replace(b"drained=32", b"drained=31"), log.replace(b"registered=1", b"registered=0", 1),
                    log.replace(b"event", b"before"), log.replace(b"original=1", b"original=0"), log.replace(b"slept=1", b"slept=0"),
                    log.replace(b"recall", b"event", 1), log.split(b"XNU")[0]):
            with self.assertRaises(RuntimeError):
                check.idle_sample(bad, True)
        with self.assertRaises(RuntimeError):
            check.idle_sample(log, False)
