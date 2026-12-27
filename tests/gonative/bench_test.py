#!/usr/bin/env python3
"""Mutation checks anchored in real bench logs. Never fabricate a successful guest."""
import argparse
from pathlib import Path
import re
import sys
import unittest

sys.dont_write_bytecode = True
from bench import inspect, read_log  # noqa: E402


def suite(path):
    record = read_log(path)
    lines = path.read_text(errors="replace").splitlines()
    n = record["cpus"]

    class Benchmark(unittest.TestCase):
        def reject(self, prefix, change):
            i = next(k for k, line in enumerate(lines) if line.startswith(prefix))
            edited = lines[:i] + change(lines[i]) + lines[i+1:]
            self.assertNotEqual(edited, lines)
            with self.assertRaises((ValueError, RuntimeError)):
                inspect("\n".join(edited), record["arch"], n, record["clock"])

        def replace(self, prefix, key, value):
            self.reject(prefix, lambda s: [re.sub(r"\b"+key+r"=\d+", key+"="+str(value), s)])

        def test_result(self):
            cpu, service = (record["phases"][p] for p in ("cpu", "json"))
            self.assertEqual((cpu["items"], cpu["checksum"]), (128, 274127134784))
            self.assertEqual((service["items"], service["checksum"], service["response_bytes"]),
                             (1024, 2706065, 39358))

        def test_missing_duplicate(self):
            for prefix in ("GO_PART phase=json ", "GO_BENCH phase=cpu ", "GLENDA:THREAD started ",
                           "GLENDA:NATIVE EXIT "):
                with self.subTest(prefix=prefix):
                    self.reject(prefix, lambda s: [])
                    self.reject(prefix, lambda s: [s, s])

        def test_worker(self):
            for key in ("tid", "items", "ready", "end", "sum", "bytes"):
                with self.subTest(key=key):
                    self.replace("GO_PART phase=json ", key, 0)
            if n > 1:
                tid = record["phases"]["cpu"]["workers"][1]["tid"]
                self.replace("GO_PART phase=cpu slot=0 ", "tid", tid)

        def test_service(self):
            for key in ("workers", "items", "sum", "bytes", "stop", "gc", "alloc", "timer"):
                with self.subTest(key=key):
                    self.replace("GO_BENCH phase=json ", key, 0)
            self.replace("GO_BENCH phase=json ", "timer", 999999)
            self.replace("GO_BENCH phase=cpu ", "stop", record["phases"]["cpu"]["stop"]+1)
            self.replace("GO_BENCH phase=cpu ", "sum", 1 << 64)

        @unittest.skipIf(n == 1, "single CPU has no cross-core receipts")
        def test_intervals(self):
            self.replace("GLENDA:NATIVE_SPAN ", "begin_ns", 0)
            self.replace("GLENDA:NATIVE_SMP ", "overlap", 0)
            self.reject("GLENDA:NATIVE_CPU ", lambda s: [s, s])
            self.reject("GLENDA:NATIVE_GATE ", lambda s: [])
            self.replace("GLENDA:NATIVE_SPANS ", "count", 0)

    print(path, flush=True)
    return unittest.defaultTestLoader.loadTestsFromTestCase(Benchmark)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("logs", type=Path, nargs="+")
    args = p.parse_args()
    tests = unittest.TestSuite(suite(f) for f in args.logs)
    sys.exit(not unittest.TextTestRunner().run(tests).wasSuccessful())
