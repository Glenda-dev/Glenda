"""Journal series controls and raw-log failure cases. No QEMU required."""
import unittest
from unittest.mock import patch

import journal_report as jr


def inputs(name="ctrl", arch="aarch64"):
    return dict(arch=arch, disk="a"*64, image="b"*64, NORMAL="c"*64, DEPENDENT="d"*64,
                CANCEL="e"*64, **jr.PROFILES[name])


def sample(i, name="ctrl", **change):
    meta = inputs(name)
    meta.update(change)
    return meta, dict(shared_ns=i, total_ns=20, cases={k: dict(log=f"{i}-{k}") for k in jr.CASES})


class Series(unittest.TestCase):
    def test_repeated_binding(self):
        for pair in ("--arch x86_64", "--image img", "--roots base", "--replay report"):
            argv = ["report", "--series", "wb", "trial"] + pair.split()*2
            with self.subTest(pair=pair), patch("sys.argv", argv), patch("sys.stderr"), \
                    patch.object(jr, "aggregate") as aggregate, self.assertRaises(SystemExit):
                jr.main()
            aggregate.assert_not_called()

    def test_strict_selection(self):
        for name in jr.PROFILES:
            jr.bind(inputs(name), name, "aarch64")
        for change in (dict(arch="x86_64"), dict(disk="bad"), dict(refill=False), dict(trace=1),
                       dict(normal_write_iops=30), dict(writeback=True), dict(load_rounds=1 << 26),
                       dict(DEPENDENT="e"*64), dict(extra="anything")):
            with self.subTest(change=change), self.assertRaises(RuntimeError):
                jr.bind(dict(inputs(), **change), "ctrl", "aarch64")
        with self.assertRaises(RuntimeError):
            jr.bind(inputs("load"), "slow", "aarch64")

    def test_rounds(self):
        with patch.object(jr, "sample", side_effect=[sample(4), sample(0), sample(2, "load")]):
            data = jr.aggregate([("ctrl", ["z", "a"]), ("load", ["b"])], ["aarch64"])
        self.assertEqual([g["profile"] for g in data["groups"]], ["ctrl", "load"])
        self.assertEqual([r["aarch64"]["shared_ns"] for r in data["groups"][0]["rounds"]], [4, 0])

    def test_binding(self):
        for row in (sample(0), sample(1, image="f"*64), sample(1, disk="f"*64), sample(1, NORMAL="f"*64)):
            with patch.object(jr, "sample", side_effect=[sample(0), row]), self.assertRaises(RuntimeError):
                jr.aggregate([("ctrl", ["a", "b"])], ["aarch64"])
        with patch.object(jr, "sample", return_value=sample(0, "load")), self.assertRaises(RuntimeError):
            jr.aggregate([("load", ["p"]), ("base", ["p2"])], ["aarch64"])
        for groups in ([], [("other", ["p"])], [("load", [])]):
            with self.assertRaises(RuntimeError):
                jr.aggregate(groups)

    def test_fsck(self):
        fs = """e2fsck 1.47.4 (6-Mar-2025)
Pass 1: Checking inodes, blocks, and sizes
Pass 2: Checking directory structure
Pass 3: Checking directory connectivity
Pass 4: Checking reference counts
Pass 5: Checking group summary information
alp-aarch64: 532/65536 files (0.0% non-contiguous), 10430/65536 blocks
"""
        self.assertEqual(jr.filesystem(fs, "aarch64"), [532, 65536, 10430, 65536])
        for bad in (fs+"errors found", fs.replace("1:", "2:"), fs.replace("10430", "99999"),
                    fs.replace("aarch64", "x86_64"), "Pass 5:"):
            with self.assertRaises(RuntimeError):
                jr.filesystem(bad, "aarch64")

    def test_routes(self):
        lines = [f"GLENDA:CPU_WORK cpu={i} entries=9 calls=0 services={int(i == 2)} dispatch=9 timers=0"
                 for i in range(4)]
        for i, origin, executor, device in [(1, 1, 2, 0), (2, 256, 0, 0), (3, 256, 0, 0)]:
            lines += [f"GLENDA:IO_OWNER ticket={i} origin={origin} executor={executor} target={device}",
                      f"GLENDA:IO_RECEIPT ticket={i} cpu={device} op=5 offset=0 bytes=4096 vectors=1 waits=1"]
        self.assertEqual(jr.roles(lines, 3), {1: (1, 2, 0)})
        for old, new in (("origin=1", "origin=3"), ("executor=2", "executor=1"),
                         ("ticket=2", "ticket=3"), ("target=0", "target=2"), ("IO_OWNER", "UNKNOWN")):
            with self.assertRaises(RuntimeError):
                jr.roles([x.replace(old, new) for x in lines], 3)

    def test_exit(self):
        lines = ["GLENDA:PARTITION epoch=4 roles=0x1", "GLENDA:JOURNAL status=0",
                 "GLENDA:IO_PENDING id=1 slot=2 tid=2 generation=4", "GLENDA:FLUSH status=0",
                 "GLENDA:CPU_RETIRED count=4", "GLENDA:FLUSH status=0", "GLENDA:ENVIRONMENT_REAPED"]
        self.assertEqual(jr.terminal(lines, "CANCEL"), 4)
        for extra in ("GLENDA:FAULT", "GLENDA:IO_REJECTED", "GLENDA:IO_CANCEL_ERROR", "TEST_JOURNAL_OK",
                      "GLENDA:IO_STORED id=1 slot=2 tid=2 generation=4", "GLENDA:FLUSH status=-5"):
            with self.assertRaises(RuntimeError):
                jr.terminal(lines + [extra], "CANCEL")
        with self.assertRaises(RuntimeError):
            jr.terminal([x.replace("generation=4", "generation=3") for x in lines], "CANCEL")

    def test_retirement(self):
        lines = ["GLENDA:IO_RESUME id=4 slot=2 tid=2 turns=3 leases=3 peers=3 overlap=0 cancel=1 status=0",
                 "GLENDA:IO_DRAIN reservations=18 withdrawn=0 completed=18 local=0 live=0",
                 "GLENDA:IO_RETIRED tickets=20 reads=1 writes=13 flushes=6 vectors=20 waits=5 failed=0 zeroed=159744"]
        self.assertTrue(jr.retirement(lines, "CANCEL")["cancel"])
        for old, new in (("status=0", "status=-5"), ("failed=0", "failed=1"),
                         ("live=0", "live=1"), ("cancel=1", "cancel=0")):
            with self.assertRaises(RuntimeError):
                jr.retirement([x.replace(old, new) for x in lines], "CANCEL")

    def test_disabled_permits(self):
        line = "GLENDA:CPU_REFILL limit=4 attempts=3 accepted=1 peak=2"
        self.assertEqual(jr.permits([line], True)["accepted"], 1)
        with self.assertRaises(RuntimeError):
            jr.permits([line], False)
        with self.assertRaises(RuntimeError):
            jr.permits([line.replace("accepted=1", "accepted=4")], True)


if __name__ == "__main__":
    unittest.main()
