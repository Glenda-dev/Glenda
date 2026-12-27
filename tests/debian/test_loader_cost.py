"""Raw row order, count, clocks and mixtures are part of the evidence."""
import unittest

import loader_cost as cost


class LoaderCost(unittest.TestCase):
    def setUp(self):
        self.lines = []
        for i in range(5):
            for mode in (cost.MODES if i % 2 == 0 else cost.MODES[::-1]):
                self.lines.append(f"TAIL {i} {mode} 9000000 2000000 3000000 4000000 5000000")
        self.lines.append("TAIL-PASS")

    def test_modes(self):
        data = cost.parse("\n".join(self.lines), "mixed")
        self.assertEqual(set(data), set(cost.MODES))
        self.assertTrue(all(len(row) == 5 for row in data.values()))
        for case in cost.CASES:
            compile(cost.source(case), f"guest_{case}.py", "exec")

    def test_reject(self):
        raw = "\n".join(self.lines)
        for bad in (raw.replace("TAIL 0", "TAIL 2", 1),
                    raw.replace("TAIL 1 tcp", "TAIL 1 fork"),
                    raw.replace("tcp 9000000 2000000", "tcp 9000000 1000000"),
                    raw.replace(" 4000000 ", " 6000000 ", 1),
                    raw + "\nTAIL-PASS", raw.replace(" 9000000 ", " 3000000 ", 1)):
            with self.assertRaises(RuntimeError):
                cost.parse(bad, "mixed")


if __name__ == "__main__":
    unittest.main()
