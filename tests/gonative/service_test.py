#!/usr/bin/env python3
"""Offline checks on a service report or one prior queue log with INFLIGHT."""
import argparse
import json
from pathlib import Path
import re
import sys
import unittest

sys.dont_write_bytecode = True
import service as s

PREFIX = "GLENDA:NATIVE_SERVICE "


def cases(text, arch, n, clock, sender, policy):
    def parse(data):
        return s.inspect(data, arch, n, clock, sender, policy)

    trace = parse(text)
    rows = [line for line in text.splitlines() if line.startswith(PREFIX)]
    first = max(rows, key=lambda line: int(re.search(r" entries=(\d+)", line)[1]))
    entries = int(re.search(r" entries=(\d+)", first)[1])

    class Evidence(unittest.TestCase):
        def reject(self, data):
            with self.assertRaises((ValueError, RuntimeError)):
                parse(data)

        def test_costs(self):
            totals = s.totals(trace["lanes"])
            self.assertEqual(len(trace["sender"]["inflight"]), n)
            self.assertEqual(totals["entries"], sum(
                m["entries"] for lane in trace["sender"]["lanes"] for m in lane["methods"].values()))
            hz = trace["evidence"]["hz"]
            for field in ("wait", "hold"):
                diff = trace[field+"_ticks"]*10**9//hz - totals[field+"_ns"]
                self.assertTrue(0 <= diff < n)
            with self.assertRaises(RuntimeError):
                s.analyze([dict(trace, sha256="same")]*2)

        def test_census(self):
            self.reject(text.replace(first, "", 1))
            self.reject(text.replace(first, first+"\n"+first, 1))
            self.reject(first+"\n"+text.replace(first, "", 1))
            self.reject(text.replace(first, re.sub(r"cpu=\d+", f"cpu={n}", first), 1))
            other = "park" if policy != "park" else "spin"
            self.reject(text.replace(first, first.replace("policy="+policy, "policy="+other), 1))
            self.reject(text.replace(first, first+" extra=0", 1))
            self.reject(text.replace(first, first.replace(f"entries={entries}", f"entries={entries+1}"), 1))

        def test_waits(self):
            for contended, parked, waits in [(entries+1, 0, 0), (0, 1, 1), (1, 0, 1), (1, 1, 0)]:
                altered = first.split(" contended=")[0]+f" contended={contended} parked={parked} waits={waits}"
                self.reject(text.replace(first, altered, 1))
            repeated = first.split(" contended=")[0]+" contended=1 parked=1 waits=3"
            changed = text.replace(first, repeated, 1)
            if policy == "park":
                parse(changed)
            else:
                self.reject(changed)

        def test_underlying_receipts(self):
            for prefix in ("GLENDA:NATIVE_INFLIGHT ", "GLENDA:NATIVE_GATE ", "GLENDA:NATIVE_CPU ",
                           "GLENDA:NATIVE_METHOD ", "GO_BENCH phase=json "):
                line = next(line for line in text.splitlines() if line.startswith(prefix))
                self.reject(text.replace(line, "", 1))
            self.reject(re.sub(r"^GLENDA:NATIVE_INFLIGHT .*\n", "", text, flags=re.M))
            self.reject(text.replace(" stale=0", " stale=1", 1))

    return unittest.defaultTestLoader.loadTestsFromTestCase(Evidence)


class Schedule(unittest.TestCase):
    def test_comparisons(self):
        def run(key, policy, elapsed):
            phases = {p: dict(items=128, elapsed_ns=elapsed, worker_pairs=1) for p in s.bench.PHASES}
            lanes = [dict(cpu=i, **{k: i+1 for k in s.SUMS+s.TAILS}) for i in range(2)]
            return dict(arch="x86_64", cpus=2, clock="local", queue="checked", service=policy,
                        phases=phases, lanes=lanes, sha256=key)
        runs = [run("a", "spin", 300), run("b", "fifo", 75),
                run("c", "spin", 100), run("d", "fifo", 125)]
        rows = {row["service"]: row for row in s.analyze(runs)}
        self.assertEqual(rows["fifo"]["phases"]["json"]["vs_spin"], 2)
        self.assertEqual(rows["spin"]["totals"]["idle_ipi"], 6)
        self.assertEqual(rows["spin"]["totals"]["max_hold_ns"], 2)
        with self.assertRaises(RuntimeError):
            s.analyze(runs[:-1])

    def test_rotation(self):
        meta = dict(arches=["riscv64"], cpus=[4, 8], clock="local", queue="checked",
                    service=["spin", "fifo", "park"], rounds=3)
        jobs = list(s.schedule(meta))
        self.assertEqual(len({job[3] for job in jobs}), 18)
        for n in meta["cpus"]:
            order = [m for _, cpu, m, _ in jobs if cpu == n]
            for pos in range(3):
                self.assertEqual(set(order[pos::3]), set(s.POLICIES))
        for change in (dict(service=["spin"]), dict(service=["fifo", "park"]),
                       dict(service=["spin", "spin"]), dict(queue="bad"), dict(clock="bad"),
                       dict(rounds=True), dict(cpus=[1]), dict(cpus=[4, 4])):
            with self.assertRaises(RuntimeError):
                list(s.schedule(meta | change))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    group = p.add_mutually_exclusive_group(required=True)
    group.add_argument("--replay", type=Path)
    group.add_argument("--fixture", type=Path, help="one prior bench_queue log with INFLIGHT")
    args = p.parse_args()
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(Schedule)
    if args.replay:
        data = s.replay(args.replay)
        s.check(data == (args.replay/"summary.json").read_text(), "changed evidence")
        meta = json.loads(data)["inputs"]
        for arch, n, policy, name in s.schedule(meta):
            text = (args.replay/name).read_text(errors="replace")
            suite.addTests(cases(text, arch, n, meta["clock"], meta["queue"], policy))
    else:
        # Insert synthetic counters only in memory for parser tests. Never
        # write the modified text to disk or use it for measurements.
        text = args.fixture.read_text(errors="replace")
        m = s.queue.filename(args.fixture.name)
        clock = re.search(r"GLENDA:NATIVE_CLOCK cpu=0 mode=(\w+)", text)[1]
        s.check(PREFIX not in text, "use --replay with actual service reports")
        for policy in s.POLICIES:
            fake = re.sub(r"^GLENDA:NATIVE_GATE cpu=(\d+) entries=(\d+) ",
                          rf"{PREFIX}cpu=\1 policy={policy} entries=\2 contended=0 parked=0 waits=0\n\g<0>",
                          text, flags=re.M)
            suite.addTests(cases(fake, m[1], int(m[2]), clock, m[3], policy))
    sys.exit(not unittest.TextTestRunner().run(suite).wasSuccessful())


if __name__ == "__main__":
    main()
