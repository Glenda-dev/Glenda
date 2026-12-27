#!/usr/bin/env python3
"""Mutation tests with a real boot as the only accepted input."""
import argparse
from pathlib import Path
import re
import sys
import unittest

sys.dont_write_bytecode = True
from churn import LIMIT, audit, inspect  # noqa: E402


def boot_suite(path, legacy):
    row = audit(path, legacy=legacy)
    lines = path.read_text(errors="replace").splitlines()
    arch, cpus = row["arch"], row["cpus"]

    class Receipts(unittest.TestCase):
        def reject(self, modified):
            self.assertNotEqual(modified, lines)
            with self.assertRaises((RuntimeError, ValueError)):
                inspect("\n".join(modified), arch, cpus, legacy=legacy)

        def replace(self, prefix, transform):
            i = next(i for i, s in enumerate(lines) if s.startswith(prefix))
            self.reject(lines[:i] + transform(lines[i]) + lines[i+1:])

        def test_original(self):
            self.assertEqual(row["certified"], not legacy)
            self.assertEqual(row["exits"], 128)
            self.assertGreater(row["stack_reuse"], 0)
            with self.assertRaises(RuntimeError):
                inspect("\n".join(lines), arch, cpus, legacy=not legacy)

        def test_duplicate_or_missing(self):
            prefixes = ["GLENDA:THREAD prepared ", "GLENDA:THREAD started ", "GLENDA:THREAD exit ",
                        "GO_CHURN ", "GLENDA:PROCESS exit ", "GLENDA:NATIVE EXIT "]
            if not legacy:
                prefixes.extend(["GLENDA:THREAD reaped ", "GO_CHURN_IDS "])
            if cpus > 1:
                prefixes.extend(["GLENDA:NATIVE_CPU ", "GLENDA:NATIVE_GATE "])
            for prefix in prefixes:
                with self.subTest(prefix=prefix):
                    self.replace(prefix, lambda s: [])
                    self.replace(prefix, lambda s: [s, s])

        def test_binding(self):
            for key, bad in (("rx", "0x81000"), ("stack", "0x10"), ("size", "8192"), ("tid", "1")):
                with self.subTest(key=key):
                    self.replace("GLENDA:THREAD prepared ",
                                 lambda s: [re.sub(key + r"=\S+", key + "=" + bad, s)])

        def test_live_stack(self):
            # Corrupt both copies of the new binding to ensure equality of
            # prepare and reaped alone cannot hide premature overlap.
            first, second = [s for s in lines if s.startswith("GLENDA:THREAD prepared ")][:2]
            base = re.search(r"stack=(\S+)", first)[1]
            tid = second.split()[2]
            for addr in (base, hex(int(base, 16) + 16)):
                self.reject([re.sub(r"stack=\S+", "stack=" + addr, s)
                             if f" {tid} stack=" in s else s for s in lines])

        def test_start_before_prepare(self):
            i = next(i for i, s in enumerate(lines) if s.startswith("GLENDA:THREAD started "))
            tid = lines[i].split()[2]
            j = next(k for k, s in enumerate(lines) if s.startswith("GLENDA:THREAD prepared " + tid + " "))
            changed = lines.copy()
            changed[i], changed[j] = changed[j], changed[i]
            self.reject(changed)

        def test_premature_reuse(self):
            i = next(i for i, s in enumerate(lines) if s.startswith("GLENDA:THREAD prepared ")
                     and int(s.split()[2].split("=")[1]) > LIMIT)
            old = int(lines[i].split()[2].split("=")[1]) - LIMIT
            j = lines.index(f"GLENDA:THREAD exit tid={old} status=0")
            self.reject(lines[:j] + [lines[i]] + lines[j:i] + lines[i+1:])

        def test_process(self):
            self.replace("GO_CHURN ", lambda s: [s.replace("unique=128", "unique=127")])
            self.replace("GO_CHURN ", lambda s: [re.sub(r"last=\d+", "last=1", s)])
            self.replace("GLENDA:THREAD exit ", lambda s: [s.replace("status=0", "status=1")])
            self.replace("GLENDA:NATIVE EXIT ", lambda s: [s + "0"] if cpus > 1 else [s + "x"])
            self.reject(lines + ["panic: after shutdown"])

        @unittest.skipIf(legacy, "old logs have no reaped receipts")
        def test_terminal(self):
            for key, bad in (("tid", "1"), ("stack", "0x6000000"), ("rx", "0x1000"), ("size", "1")):
                with self.subTest(key=key):
                    self.replace("GLENDA:THREAD reaped ",
                                 lambda s: [re.sub(key + r"=\S+", key + "=" + bad, s)])
            i = next(i for i, s in enumerate(lines) if s.startswith("GLENDA:THREAD reaped "))
            tid = lines[i].split()[2]
            j = lines.index("GLENDA:THREAD exit " + tid + " status=0")
            changed = lines.copy()
            changed[i], changed[j] = changed[j], changed[i]
            self.reject(changed)
            self.replace("GO_CHURN_IDS ", lambda s: [" ".join(s.split()[:-1] + [s.split()[2]])])
            self.replace("GO_CHURN_IDS ", lambda s: [s.replace("offset=0 ", "offset=16 ")])

        @unittest.skipIf(legacy, "old logs have no ID list")
        def test_generation_order(self):
            coords = [(i, j) for i, line in enumerate(lines) if line.startswith("GO_CHURN_IDS ")
                      for j in range(2, 18)]
            changed = lines.copy()
            # Select two non-endpoint IDs of the same execution slot
            # from different rows. Their lifetimes cannot overlap.
            i, j, k, m = next((i, j, k, m) for i, j in coords[1:-1] for k, m in coords[1:-1]
                              if i < k and (int(lines[k].split()[m])-int(lines[i].split()[j])) % LIMIT == 0)
            early, late = lines[i].split(), lines[k].split()
            early[j], late[m] = late[m], early[j]
            changed[i], changed[k] = " ".join(early), " ".join(late)
            self.reject(changed)

    print(path, flush=True)
    return unittest.defaultTestLoader.loadTestsFromTestCase(Receipts)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("paths", nargs="+", type=Path)
    parser.add_argument("--legacy", action="store_true")
    args = parser.parse_args()
    suite = unittest.TestSuite(boot_suite(path, args.legacy) for path in args.paths)
    sys.exit(not unittest.TextTestRunner().run(suite).wasSuccessful())
