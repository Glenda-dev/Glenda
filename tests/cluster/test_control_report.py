import unittest
from copy import deepcopy
from itertools import product

import control_report
import evidence
import handles
import pairs


class ControlEvidenceTests(unittest.TestCase):
    def test_original_description_and_shutdown_gate(self):
        logs = {
            1: b"""GLENDA:NODE online id=1 boot=5 leader=2
GLENDA:HANDLES A frozen inode=12 orphan=15 pages=22 fds=4 descriptions=3
old-flush=denied inode=12 offset=8
GLENDA:REVIEW gate=5 reports=2 passes=2 local-services=1 leader=2 stable=true observed-by=B
GLENDA:NODE completed id=1 workload=handles
""",
            2: b"""GLENDA:HANDOFF B active mount=8 volume=42 waiting-for-A
GLENDA:REVIEW B observed gate=5 source=5 decision=settled pending=0 version=6
GLENDA:HANDOFF B old-result mount=8 volume=42
GLENDA:HANDLES B inode=12 new=14 orphan=15 cold=1 lock=conflict-retained-released alias=16 orphan-released=1
read-write-sync-reopen inode=12 offset=16
GLENDA:NODE completed id=2 workload=handles
""",
            3: b"GLENDA:HANDOFF C writer=B volume=42 mount=8\n",
        }
        self.assertEqual(handles.verify(logs)["review_version"], 6)
        for node, old, new in [
            (1, b"pages=22", b"pages=2049"), (1, b"leader=2 stable", b"leader=1 stable"),
            (1, b"boot=5", b"boot=6"), (1, b"offset=8", b"offset=9"),
            (2, b"new=14", b"new=12"), (2, b"cold=1", b"cold=2"),
            (2, b"pending=0", b"pending=1"), (2, b"source=5", b"source=7"),
            (2, b"orphan=15", b"orphan=16"), (3, b"writer=B", b"writer=A"),
        ]:
            with self.subTest(old=old), self.assertRaises(RuntimeError):
                handles.verify({**logs, node: logs[node].replace(old, new)})
        with self.assertRaises(RuntimeError):
            handles.verify({**logs, 2: logs[2] * 2})
        lines = logs[2].splitlines()
        lines[1], lines[2] = lines[2], lines[1]
        with self.assertRaises(RuntimeError):
            handles.verify({**logs, 2: b"\n".join(lines)})

    def test_both_shutdown_refusals_precede_the_receipt(self):
        logs = {
            1: b"""GLENDA:GATE A retry=1 reason=pending shutdown=denied
GLENDA:GATE A retry=2 reason=missing-confirmation shutdown=denied
GLENDA:REVIEW gate=5 reports=2
""",
            2: b"""GLENDA:GATE B prepared source=5 object=714 generation=7 published=false
GLENDA:GATE B page source=5 version=6 pending=1 activation=denied late=denied original=cancelled
GLENDA:GATE B page source=5 version=7 pending=0
GLENDA:GATE B confirmation source=5 version=7 pending=0 result=withheld
GLENDA:GATE B page source=5 version=7 pending=0
GLENDA:GATE B confirmation source=5 version=7 pending=0 result=delivered
GLENDA:REVIEW B observed gate=5
""",
            3: b"",
        }
        self.assertEqual(handles.verify_refusals(logs, 5, 7)["refusals"], 2)
        for node, old, new in (
            (1, b"shutdown=denied", b"shutdown=allowed"),
            (2, b"source=5", b"source=6"),
            (2, b"version=6", b"version=7"),
            (2, b"result=withheld", b"result=delivered"),
            (2, b"pending=1", b"pending=0"),
            (2, b"activation=denied", b"activation=allowed"),
            (2, b"GLENDA:GATE B page source=5 version=7 pending=0\n", b""),
        ):
            with self.subTest(node=node, old=old), self.assertRaises(RuntimeError):
                handles.verify_refusals({**logs, node: logs[node].replace(old, new, 1)}, 5, 7)
        with self.assertRaises(RuntimeError):
            handles.verify_refusals({**logs, 1: b"GLENDA:REVIEW gate=5\n" + logs[1]}, 5, 7)

    def test_cost_receipts(self):
        raw = (b"GLENDA:COST node=1 control=2 block=3 p50_ns=10 p99_ns=15 block_p50_ns=9 "
               b"block_p99_ns=12 elapsed_ns=100 pause_ns=50 review_ns=11 services=1 saves=4 "
               b"syncs=12 useful=8192 staged=8240 peak=1 dropped=0")
        self.assertEqual(control_report.storage_cost(raw, 1)["syncs"], 12)
        for bad in (raw + b" syncs=12", raw.replace(b"staged=8240", b"staged=10"),
                    raw.replace(b"p99_ns=15", b"p99_ns=4"), raw.replace(b"syncs=12", b"syncs=9"),
                    raw.replace(b"dropped=0", b"dropped=1")):
            with self.assertRaises(ValueError):
                control_report.storage_cost(bad, 1)

    def test_each_lane_has_its_own_boundary(self):
        final = {n: {"lanes": {f"{p}.{i}": {"write": i, "read": i}
                              for p in (1, 2, 3) if p != n for i in (0, 1)}} for n in (1, 2, 3)}
        final[1]["lanes"]["2.1"]["write"] += 1
        final[3]["lanes"]["1.1"]["read"] += 1
        pairs.check_direct(final)
        pairs.check_direct({str(n): v for n, v in final.items()})
        for node, lane, method in ((1, "2.1", "write"), (3, "1.1", "read"), (1, "3.0", "write")):
            bad = deepcopy(final)
            bad[node]["lanes"][lane][method] += 1
            with self.assertRaises(ValueError):
                pairs.check_direct(bad)

    def test_matrix_has_both_transports_and_one_kernel(self):
        trials = [dict(arch=arch, profile=p, qemu="q", kernel="k", workload="pairs",
                       inputs=f"{arch}-{p}", fabric={"fresh": dict(linux="l", initrd="r")} if p else {})
                  for arch, p in product(evidence.ISAS, (0, 1))]
        self.assertEqual(control_report.combine(trials, "pairs")["cases"], 8)
        for change in (dict(kernel="x"), dict(qemu="y"), dict(workload="cuts"),
                       dict(inputs=trials[1]["inputs"]), dict(fabric={"fresh": dict(linux="x", initrd="r")})):
            with self.assertRaises(ValueError):
                control_report.combine([{**trials[0], **change}, *trials[1:]], "pairs")
        for bad in (trials[1:], trials + trials[:1]):
            with self.assertRaises(ValueError):
                control_report.combine(bad, "pairs")
