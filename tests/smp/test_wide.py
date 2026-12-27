"""A small valid record and the same rejection checks applied to real guests."""
from pathlib import Path
import sys
import unittest

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
import wide  # noqa: E402
from wide_report import reject  # noqa: E402


class Rotation(unittest.TestCase):
    def test_orders(self):
        meta = dict(rounds=2, arch="riscv64", cpus=[1, 3, 64], limits=[1, 4, 8], order=2)
        jobs = list(wide.schedule(meta))
        self.assertEqual(len({name for _, _, _, name in jobs}), 18)
        for cpu in meta["cpus"]:
            a, b = [[k for trial, n, k, _ in jobs if trial == i and n == cpu] for i in range(2)]
            self.assertEqual(a, b[::-1])
        for override in (dict(limits=[1, 9]), dict(cpus=[3, 3]), dict(cpus=[65]), dict(rounds=0)):
            with self.assertRaises(RuntimeError):
                list(wide.schedule(meta | override))

    def test_replay(self):
        lines = ["root=0x1000 direct_bytes=123456 cpus=2", "online=2 boot_hwid=1",
                 "GLENDA:CALL_REMOTE peers=1 immediate=1 deferred=1",
                 "GLENDA:DISPATCH_SET cpus=2 first=0 offline=256",
                 "SMP_ROTATE 0 1 0 1 16000001 32000001",
                 "SMP_ROTATE 1 2 1 0 32000002 16000002",
                 "SMP_ROTATED 2 3 16000000 1 3"]
        for i in range(2):
            lines.extend([
                f"GLENDA:CPU_DRAIN cpu={i} issued=2 posted=2 received=2 discarded=0",
                f"GLENDA:CPU_QUEUE cpu={i} high=1 deferred=0",
                f"GLENDA:CPU_COMPLETIONS cpu={i} turns=2 drained=2 remote=0 batch=1 high=1 dwell_ns=1 limit=4",
                f"GLENDA:CPU_WORK cpu={i} entries=2 calls=1 services=3 dispatch=2 timers=0",
                f"GLENDA:CPU_TIME cpu={i} user_ns=1 system_ns=1 idle_ns=1 policy_wait_ns=0 idle_ipi=1 user_ipi=0",
                f"GLENDA:CPU_ACCOUNT cpu={i} switches=2 sleep_ticks=1 idle_ticks=1 wait_ticks=0",
                f"GLENDA:CPU_SPAN cpu={i} slot={i+1} tid={i+1} decision={256+i} root=0x1000 start={i+1} end=4",
            ])
        lines.extend(["GLENDA:CPU_OVERLAP width=2", "GLENDA:CPU_REFILL limit=4 attempts=1 accepted=1 peak=2",
                      "GLENDA:CPU_RETIRED count=2", "GLENDA:FLUSH status=0", "GLENDA:ENVIRONMENT_REAPED"])
        self.assertEqual(wide.parse(lines, "riscv64", 2, 4)["common_ticks"], 2)
        self.assertEqual(reject(lines, "riscv64", 2, 4), 23)
        with self.assertRaises(RuntimeError):
            wide.parse(lines, "riscv64", 2, 1)
