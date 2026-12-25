"""Host-side rejection tests for the four-module diagnostic."""
import unittest

from go_chain import CARRIER, LEGACY, events, verify

INDEX = "1" * 64


class ChainTranscript(unittest.TestCase):
    def setUp(self):
        self.lines = [line + " run_ns=12000 wall_ns=35000" if line.startswith("GLENDA:NATIVE_SLICE") else line
                      for line in events("riscv64", INDEX)]

    def check(self, lines):
        serial = ("boot cpus=1\r\n" + "\r\n".join(lines) + "\r\n").encode()
        verify(serial, "riscv64", INDEX)

    def test_legacy_is_explicit(self):
        old = events("riscv64", INDEX, schema=LEGACY)
        verify(("boot cpus=1\n" + "\n".join(old)).encode(), "riscv64", INDEX, schema=LEGACY)
        with self.assertRaises(RuntimeError):
            self.check(old)

    def test_registration_is_required(self):
        old = [s for s in self.lines if not s.startswith("GLENDA:CHAIN_BIND")]
        verify(("boot cpus=1\n" + "\n".join(old)).encode(), "riscv64", INDEX, schema=CARRIER)
        with self.assertRaises(RuntimeError):
            self.check(old)

    def test_exact_chain(self):
        self.check(self.lines)

    def test_reject_missing_or_duplicate_events(self):
        for i, line in enumerate(self.lines):
            with self.subTest(line=line):
                with self.assertRaises(RuntimeError):
                    self.check(self.lines[:i] + self.lines[i+1:])
                with self.assertRaises(RuntimeError):
                    self.check(self.lines + [line])

    def test_reject_wrong_build_order_or_outcome(self):
        serial = "\n".join(self.lines)
        for change in [("subject=carrier", "subject=first"), ("tls=1", "tls=0"),
                       ("run_ns=12000", "run_ns=64000000"), ("private=denied", "private=allowed"),
                       ("principal=16384", "principal=16385"), (INDEX, "2"*64), ("machine=243", "machine=62"),
                       ("trace=12343234321", "trace=1234321"),
                       ("busy=2", "busy=1"), ("replay=0", "replay=1"),
                       ("go-chain-c", "go-receive")]:
            with self.subTest(change=change), self.assertRaises(RuntimeError):
                self.check(serial.replace(*change).splitlines())
        for line in ["GLENDA:FAIL late", "GLENDA:GO_DRAIN", "GLENDA:RESIDENT"]:
            with self.assertRaises(RuntimeError):
                self.check(self.lines + [line])
        with self.assertRaises(RuntimeError):
            self.check(self.lines[::-1])


if __name__ == "__main__":
    unittest.main()
