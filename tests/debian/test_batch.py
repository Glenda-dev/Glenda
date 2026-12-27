"""Fail closed when timer, command or completion evidence changes."""
import unittest
import batch


class BatchTests(unittest.TestCase):
    data = "".join(f"BATCH {i} 4000000 2000000 2000000 2100000 2200000 2300000\n"
                   for i in range(4)) + "BATCH-PASS"
    serial = (b"GLENDA:CPU_DRAIN cpu=0 issued=4 posted=4 received=4 discarded=0\n"
              b"GLENDA:CPU_DRAIN cpu=1 issued=3 posted=3 received=3 discarded=0\n"
              b"GLENDA:CPU_OVERLAP width=2\n")

    def test_observed(self):
        result = batch.parse(self.data, self.serial, 2)
        self.assertEqual(result["total_ns"], 18000000)
        self.assertEqual(result["boot_received"], [4, 3])

    def test_workload(self):
        for changed in (self.data.replace("BATCH 2", "BATCH 3"), self.data[:-1],
                        self.data.replace(" 2100000", " 1100000"),
                        self.data.replace(" 4000000", " 0")):
            with self.assertRaises(RuntimeError):
                batch.parse(changed, self.serial, 2)

    def test_accounting(self):
        for changed in (self.serial * 2, self.serial.replace(b"cpu=1", b"cpu=0"),
                        self.serial.replace(b"received=4", b"received=3"),
                        self.serial.replace(b"discarded=0", b"discarded=1"),
                        self.serial.replace(b"width=2", b"width=3")):
            with self.assertRaises(RuntimeError):
                batch.parse(self.data, changed, 2)


if __name__ == "__main__":
    unittest.main()
