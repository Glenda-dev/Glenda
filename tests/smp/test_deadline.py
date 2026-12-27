"""Reject early deadlines, incomplete runs and missing UART interruption."""
import unittest

from deadline import readings


class ClockProbe(unittest.TestCase):
    def test_quiet(self):
        rows = ["DEADLINE T 100000000"] * 4
        self.assertEqual(readings(rows, False), [100000000] * 4)
        for bad in (rows[:-1], rows + rows, rows[:3] + ["DEADLINE T 99999999"]):
            with self.assertRaises(RuntimeError):
                readings(bad, False)

    def test_events(self):
        rows = ["DEADLINE S 30000000", "DEADLINE L 180000000", "DEADLINE A 50000000",
                "DEADLINE P 20000000", "DEADLINE UART", "^CDEADLINE I 58000000"]
        self.assertEqual(readings(rows, True)[-1], 58000000)
        for bad in (rows[:4] + rows[5:], rows[:5], rows[::-1],
                    rows[:2] + ["DEADLINE A 850000000"] + rows[3:],
                    rows[:2] + ["DEADLINE A 49999999"] + rows[3:],
                    rows[:3] + ["DEADLINE P 19999999"] + rows[4:],
                    rows[:-1] + ["DEADLINE I 950000000"]):
            with self.assertRaises(RuntimeError):
                readings(bad, True)


if __name__ == "__main__":
    unittest.main()
