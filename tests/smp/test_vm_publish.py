"""The fixed work contains three modes, six samples and an alternating order."""
import unittest

import vm_publish as app


class Publish(unittest.TestCase):
    def test_rows(self):
        rows = [f"VM_PUBLISH {j if i % 2 == 0 else 2-j} {i} {10*i+j+1}"
                for i in range(6) for j in range(3)]
        result = app.observations(rows)
        self.assertEqual(result["threads"], [1, 13, 21, 33, 41, 53])
        for bad in (rows[:-1], rows * 2, rows[::-1], rows[1:] + rows[:1],
                    ["VM_PUBLISH 0 0 0"] + rows[1:],
                    [f"VM_PUBLISH 0 0 {1 << 64}"] + rows[1:]):
            with self.assertRaises(RuntimeError):
                app.observations(bad)

    def test_counts(self):
        key = "USER_COW faults"
        line = "GLENDA:USER_COW faults=5"
        self.assertEqual(app.count([line], key), 5)
        for bad in ([], [line] * 2, [line + "a"], [line[:-1] + "0"]):
            with self.assertRaises(RuntimeError):
                app.count(bad, key)


if __name__ == "__main__":
    unittest.main()
