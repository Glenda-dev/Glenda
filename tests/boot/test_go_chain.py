"""Host-side rejection tests for the four-module diagnostic."""
import unittest

from go_chain import BOUND, CARRIER, LEGACY, RESUMED, REVOKED, SHADOW, STACK, SCHEMA, events, verify
from go_runtime import KHANDLE, LOAD, MARK, PINS, SELECT

INDEX = "1" * 64


class ChainTranscript(unittest.TestCase):
    def setUp(self):
        self.lines = self.transcript(SCHEMA)

    def transcript(self, schema):
        lines = events("riscv64", INDEX, schema=schema)
        for i, line in enumerate(lines):
            if line.startswith("GLENDA:NATIVE_SLICE"):
                expired = schema in (RESUMED, REVOKED, SHADOW, STACK, SCHEMA) and line.endswith("principal=16384 seq=5")
                lines[i] += (" run_ns=64000010 wall_ns=100000000" if expired
                             else " run_ns=12000 wall_ns=35000")
        return lines

    def check(self, lines):
        serial = ("boot cpus=1\r\n" + "\r\n".join(lines) + "\r\n").encode()
        verify(serial, "riscv64", INDEX)

    def test_legacy_is_explicit(self):
        old = events("riscv64", INDEX, schema=LEGACY)
        verify(("boot cpus=1\n" + "\n".join(old)).encode(), "riscv64", INDEX, schema=LEGACY)
        with self.assertRaises(RuntimeError):
            self.check(old)

    def test_unrelated_wait_records(self):
        for marker in ("WATCH_EDGE", "NOTIFY_WAIT", "PROGRESS_WAIT", "WAIT_EXPIRED"):
            with self.subTest(marker=marker), self.assertRaises(RuntimeError):
                self.check(self.lines[:2] + ["GLENDA:"+marker] + self.lines[2:])

    def test_reject_dispatch_takeover(self):
        for marker in ("GLENDA:NATIVE_ABANDON wait=8 claim=1 roots=0 resume=0",
                       "GLENDA:NATIVE_DISCARD wait=8 reply=1 collect=1 stale=1 resume=0"):
            with self.subTest(marker=marker), self.assertRaises(RuntimeError):
                self.check(self.lines[:2] + [marker] + self.lines[2:])

    def test_reject_select_mark_and_pin_evidence(self):
        for marker in SELECT + MARK + PINS + LOAD + (KHANDLE, "GLENDA:CARRIER_CLOCK auth=1",
                                                     "GLENDA:CARRIER_WINDOW now=100 end=99"):
            with self.subTest(marker=marker), self.assertRaises(RuntimeError):
                self.check(self.lines[:2] + [marker] + self.lines[2:])

    def test_registration_is_required(self):
        old = self.transcript(CARRIER)
        verify(("boot cpus=1\n" + "\n".join(old)).encode(), "riscv64", INDEX, schema=CARRIER)
        with self.assertRaises(RuntimeError):
            self.check(old)

    def test_expiry_is_required(self):
        old = self.transcript(BOUND)
        verify(("boot cpus=1\n" + "\n".join(old)).encode(), "riscv64", INDEX, schema=BOUND)
        with self.assertRaises(RuntimeError):
            self.check(old)
        for mutation in [("100000000", "1999999999"), ("64000010", "63999999"), ("seq=9", "seq=5"),
                         ("grants=5", "grants=4"), ("frames=2", "frames=1")]:
            with self.subTest(mutation=mutation), self.assertRaises(RuntimeError):
                self.check("\n".join(self.lines).replace(*mutation).splitlines())

    def test_revocation_requires_all_three_terminal_results(self):
        old = self.transcript(RESUMED)
        verify(("boot cpus=1\n" + "\n".join(old)).encode(), "riscv64", INDEX, schema=RESUMED)
        with self.assertRaises(RuntimeError):
            self.check(old)
        for mutation in [("unknown=3", "unknown=2"), ("order=432", "order=234"),
                         ("calls=20", "calls=19"), ("effects=1", "effects=2")]:
            with self.subTest(mutation=mutation), self.assertRaises(RuntimeError):
                self.check("\n".join(self.lines).replace(*mutation).splitlines())

    def test_shadow_scan_and_retirement_are_required(self):
        old = self.transcript(REVOKED)
        verify(("boot cpus=1\n" + "\n".join(old)).encode(), "riscv64", INDEX, schema=REVOKED)
        with self.assertRaises(RuntimeError):
            self.check(old)
        for mutation in [("entry=28", "entry=27"), ("body=28", "body=27"),
                         ("exit=24", "exit=28"), ("retired=4", "retired=3"), ("live=0", "live=1")]:
            with self.subTest(mutation=mutation), self.assertRaises(RuntimeError):
                self.check("\n".join(self.lines).replace(*mutation).splitlines())

    def test_abi_stack_samples_are_required(self):
        old = self.transcript(SHADOW)
        verify(("boot cpus=1\n" + "\n".join(old)).encode(), "riscv64", INDEX, schema=SHADOW)
        with self.assertRaises(RuntimeError):
            self.check(old)
        for mutation in [("samples=105", "samples=104"), ("review=1", "review=0"),
                         ("64,80,64,64", "80,80,80,80")]:
            with self.subTest(mutation=mutation), self.assertRaises(RuntimeError):
                self.check("\n".join(self.lines).replace(*mutation).splitlines())

    def test_distinct_contender_and_one_admitted_retry(self):
        old = self.transcript(STACK)
        verify(("boot cpus=1\n" + "\n".join(old)).encode(), "riscv64", INDEX, schema=STACK)
        with self.assertRaises(RuntimeError):
            self.check(old)
        for change in [("peer=16385", "peer=16384"), ("result=busy", "result=denied"),
                       ("commits=0", "commits=1"), ("commits=1", "commits=2"),
                       ("child=denied", "child=entered"), ("samples=12", "samples=11"),
                       ("thread=2", "thread=1"), ("seq=13", "seq=9")]:
            with self.subTest(change=change), self.assertRaises(RuntimeError):
                self.check("\n".join(self.lines).replace(*change).splitlines())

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
        for change in [("subject=carrier", "subject=first"), ("tls=2", "tls=1"),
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
