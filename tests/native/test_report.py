"""Negative boot evidence must survive replay from logs, even with fresh digests."""
import argparse
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from suite import FAULTS
from system import WORKER_EXIT, add_expectations, inspect_log


READY = b"GLENDA:SERVICE native-execution ready\n"
BEGIN = b"GLENDA:NATIVE machine=62 GNA1=143 B2=0x46 entry=0x400000 interpreter=true\n"
END = b"GLENDA:NATIVE EXIT status=31 requests=13\n"


class Denials(unittest.TestCase):
    def inspect(self, case, data):
        parser = argparse.ArgumentParser()
        add_expectations(parser)
        with TemporaryDirectory() as folder:
            log = Path(folder)/"x86_64.log"
            log.write_bytes(data)
            return inspect_log("x86_64", log, parser.parse_args(FAULTS[case]))

    def test_refusal_must_precede_user_execution(self):
        denied = b"GLENDA:FAIL incompatible native clock domain\n"
        self.assertIn("refused", self.inspect("no-clock", READY + denied))
        for log in (READY + BEGIN + denied, READY + denied + denied, READY + denied + END):
            with self.assertRaises(RuntimeError):
                self.inspect("no-clock", log)

    def test_expected_exit_and_machine(self):
        log = READY + BEGIN + END
        self.assertEqual(self.inspect("no-eventfd", log)["status"], 31)
        for old, new in ((b"31", b"0"), (b"62", b"183"), (b"requests=13", b"requests=0")):
            with self.assertRaises(RuntimeError):
                self.inspect("no-eventfd", log.replace(old, new))

    def test_static_without_runtime_has_no_requests(self):
        parser = argparse.ArgumentParser()
        add_expectations(parser)
        flags = parser.parse_args(["--unbound"])
        log = READY + BEGIN.replace(b"true", b"false") + b"GLENDA:NATIVE EXIT status=126 requests=0\n"
        with TemporaryDirectory() as folder:
            path = Path(folder)/"x86_64.log"
            path.write_bytes(log)
            self.assertEqual(inspect_log("x86_64", path, flags)["requests"], 0)
            for bad in (log.replace(b"requests=0", b"requests=1"), log.replace(b"false", b"true"),
                        log.replace(b"126", b"0"), log + b"GLENDA:STATIC TLS signal pthread ok"):
                path.write_bytes(bad)
                with self.assertRaises(RuntimeError):
                    inspect_log("x86_64", path, flags)

    def test_worker_failure_must_reach_surviving_master(self):
        fault = FAULTS["no-nginx-eventfd"][1].encode()
        stages = [READY, BEGIN, b"GLENDA:FORK parent=1 child=2 pid=2", fault,
                  b"GLENDA:PROCESS exit pid=2 status=2 wait=512", WORKER_EXIT]
        log = b"\n".join(stages)
        self.assertTrue(self.inspect("no-nginx-eventfd", log)["master_survived"])
        for bad in (log.replace(fault, b""), log + b"\n" + WORKER_EXIT, log + END,
                    log + b"\nGLENDA:PROCESS exit pid=1 status=0",
                    b"\n".join(stages[:4] + stages[4:][::-1])):
            with self.assertRaises(RuntimeError):
                self.inspect("no-nginx-eventfd", bad)


if __name__ == "__main__":
    unittest.main()
