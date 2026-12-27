"""Negative examples for the SMP syscall log reader. No emulated run is claimed."""
import sys
import unittest
from pathlib import Path

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parent))
from syscalls import FIELDS, cpu_work, guest  # noqa: E402


class Syscalls(unittest.TestCase):
    def test_each_cpu(self):
        rows = ["GLENDA:CPU_WORK " + " ".join(f"{k}={i if k == 'cpu' else 2}" for k in FIELDS)
                for i in range(2)]
        self.assertEqual([r["cpu"] for r in cpu_work(rows[::-1], 2)], [0, 1])
        for invalid in (rows[:1], rows + rows[1:], [rows[0], rows[1].replace("cpu=1", "cpu=2")],
                        [line.replace("timers=2", "timers=0") for line in rows],
                        [line.replace("entries=2", "entries=1") for line in rows]):
            with self.assertRaises(RuntimeError):
                cpu_work(invalid, 2)
        for name in ("entries", "calls", "services", "dispatch"):
            with self.assertRaises(RuntimeError):
                cpu_work([rows[0], rows[1].replace(f"{name}=2", f"{name}=0")], 2)

    def test_migration_and_completion(self):
        record = ("SMP_SYSCALLS workers=4 rounds=128 visits=512 sum=1280 woken=4 "
                  "elapsed_ns=500 tids=2,3,4,5 masks=1,2,1,3")
        self.assertEqual(guest(record, 2)["migrated"], [5])
        for old, new in (("workers=4", "workers=2"), ("rounds=128", "rounds=127"),
                         ("visits=512", "visits=513"), ("sum=1280", "sum=1279"),
                         ("woken=4", "woken=0"), ("elapsed_ns=500", "elapsed_ns=0"),
                         ("2,3,4,5", "2,3,4,4"), ("1,2,1,3", "1,2,1,2"),
                         ("1,2,1,3", "1,2,1,5"), ("1,2,1,3", "1,2,0,3")):
            with self.assertRaises(RuntimeError):
                guest(record.replace(old, new), 2)

    def test_directed(self):
        record = ("SMP_SYSCALLS workers=4 rounds=128 visits=512 sum=1280 woken=4 "
                  "elapsed_ns=500 tids=2,3,4,5 masks=3,3,3,3 affinity=1,256,256,1")
        self.assertEqual(guest(record, 2, directed=True)["affinity"],
                         [[0, 1], [1, 0], [1, 0], [0, 1]])
        for mutated in (record.split(" affinity")[0], record[:-2], record[:-1] + "0",
                        record.replace("3,3,3,3", "3,3,1,3"), record.replace("256", "512")):
            with self.assertRaises(RuntimeError):
                guest(mutated, 2, directed=True)


if __name__ == "__main__":
    unittest.main()
