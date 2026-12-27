#!/usr/bin/env python3
"""Check real Go queue runs and reject altered modes, costs, and terminal receipts."""
import argparse
from pathlib import Path
import re
import sys
import unittest

sys.dont_write_bytecode = True
import bench_queue as queue  # noqa: E402


def cases(path, clock):
    run = queue.read(path, clock)
    text = path.read_text(errors="replace")
    mode, n = run["queue"], run["cpus"]

    class NativeQueue(unittest.TestCase):
        def reject(self, changed, policy=mode, timing=clock):
            with self.assertRaises((ValueError, RuntimeError)):
                queue.inspect(changed, run["arch"], n, timing, policy)

        def mutate(self, prefix, name):
            original = next(s for s in text.splitlines() if s.startswith(prefix))
            altered = re.sub(r"\b"+name+r"=(\d+)", lambda m: name+"="+str(int(m[1])+1), original)
            self.assertNotEqual(original, altered)
            self.reject(text.replace(original, altered, 1))

        def test_success(self):
            s = run["sender"]
            self.assertEqual(run["requests"], s["totals"]["kick"])
            self.assertEqual(run["requests"], s["totals"]["ack"]+s["exit_gap"])
            self.assertTrue(1 <= s["exit_gap"] <= run["carriers"])
            with self.assertRaises(RuntimeError):
                queue.analyze([run, run])

        def test_settings(self):
            for other in set(queue.MODES)-{mode}:
                self.reject(text, policy=other)
            self.reject(text, timing="gate" if clock == "local" else "local")
            self.reject(text.replace(f"mode={mode} attempts=", "mode=invalid attempts=", 1))
            self.reject(text.replace("GLENDA:NATIVE_QUEUE cpu=0", "GLENDA:NATIVE_QUEUE cpu=1"))

        def test_counts(self):
            for key in ("accepted", "acks", "local", "attempts", "errors", "gate"):
                with self.subTest(key=key):
                    self.mutate("GLENDA:NATIVE_QUEUE ", key)
            for kind in ("ack", "submit", "other"):
                for key in ("entries", "wait", "hold"):
                    with self.subTest(kind=kind, key=key):
                        self.mutate(f"GLENDA:NATIVE_METHOD cpu=0 kind={kind} ", key)

        def test_completion(self):
            for line in ("GLENDA:PROCESS exit ", "GLENDA:NATIVE EXIT ", "GLENDA:NATIVE_METHOD ",
                         "GLENDA:NATIVE_QUEUE ", "GO_BENCH phase=json "):
                with self.subTest(line=line):
                    s = next(s for s in text.splitlines() if s.startswith(line))
                    self.reject(text.replace(s, "", 1))
                    self.reject(text.replace(s, s+"\n"+s, 1))
            self.reject(text.replace("NATIVE EXIT status=0", "NATIVE EXIT status=1"))
            self.mutate("GLENDA:NATIVE EXIT ", "requests")

        def test_terminal(self):
            self.mutate("GLENDA:NATIVE_CPU ", "calls")
            prefix = "GLENDA:NATIVE_INFLIGHT "
            entries = [s for s in text.splitlines() if s.startswith(prefix)]
            if not entries:
                self.assertEqual(run["sender"]["inflight"], [])
                return
            self.assertEqual(len(entries), n)
            self.reject(text.replace(entries[0], "", 1))
            self.reject(text.replace(entries[0], entries[0]+"\n"+entries[0], 1))
            self.mutate(prefix, "stale")
            for original in entries:
                for key, invalid in (("method", 0x526), ("tid", 1 << 60), ("published", 2)):
                    altered = re.sub(key+r"=\d+", key+"="+str(invalid), original)
                    self.reject(text.replace(original, altered, 1))
                if " tid=0 " not in original:
                    empty = original.split(" tid=")[0]+" tid=0 method=0 published=0 stale=0"
                    self.reject(text.replace(original, empty, 1))

        @unittest.skipIf(mode == "gate", "no local receipts")
        def test_ack(self):
            for name in ("drained", "direct"):
                self.mutate("GLENDA:NATIVE_ACK ", name)
            self.reject(re.sub(r"changed=\d+", "changed=999999999", text, count=1))
            self.reject(text.replace("GLENDA:NATIVE_ACK cpu=0", "GLENDA:NATIVE_ACK cpu=1"))

    print(path, flush=True)
    return unittest.defaultTestLoader.loadTestsFromTestCase(NativeQueue)


class Schedule(unittest.TestCase):
    def test_explicit(self):
        meta = dict(arches=["x86_64"], cpus=[2], clock="gate", queue=["gate", "ack-only"], rounds=2)
        self.assertEqual([q for _, _, q, _ in queue.schedule(meta)], ["gate", "ack-only", "ack-only", "gate"])
        for change in (dict(cpus=[1]), dict(queue=["gate"]), dict(queue=["ack-only"]),
                       dict(queue=["checked", "checked", "gate"]), dict(clock=["gate", "local"])):
            with self.assertRaises(RuntimeError):
                list(queue.schedule(meta | change))


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--clock", choices=("gate", "local"), required=True)
    p.add_argument("logs", nargs="+", type=Path)
    args = p.parse_args()
    tests = unittest.TestSuite(cases(path, args.clock) for path in args.logs)
    tests.addTests(unittest.defaultTestLoader.loadTestsFromTestCase(Schedule))
    sys.exit(not unittest.TextTestRunner().run(tests).wasSuccessful())
