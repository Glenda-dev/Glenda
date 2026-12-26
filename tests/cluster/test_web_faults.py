import unittest

from web_faults import gaps, progress


class ReadProgress(unittest.TestCase):
    def test_partial_overlap_and_new_maximum(self):
        # The largest raw gap overlaps the pause. Once overlap is removed
        # the maximum comes from a different pair of samples.
        self.assertEqual(gaps([0, 10, 40, 60], 7, 35),
                         dict(samples=4, raw_ns=30, adjusted_ns=20, intentional_ns=28))
        self.assertEqual(gaps([0, 6, 20], 10, 13)["adjusted_ns"], 11)
        self.assertEqual(gaps([0, 6, 20], 21, 25)["adjusted_ns"], 14)
        self.assertEqual(gaps([0, 6, 20], 0, 20)["adjusted_ns"], 0)

    def test_require_each_body(self):
        rows = [dict(client_ns=i*100) for i in range(16)]
        rows[3]["paused_ns"] = 280
        rows[9]["reading_ns"] = 880
        for index in (6, 10, 12, 15):
            rows[index].update(length=5000 if index == 10 else 99,
                               connection="original" if index in (10, 12) else "other")
            rows[index]["progress"] = [[index*100-5, rows[index]["length"]]]
        self.assertEqual(progress(rows), dict(samples=4, raw_ns=620, adjusted_ns=200,
                                              intentional_ns=600))
        for key, invalid in ((10, [[995, 4999]]), (6, []), (15, [[1501, 99]]),
                             (12, [[1190, 50], [1191, 49], [1195, 99]])):
            prior = rows[key]["progress"]
            rows[key]["progress"] = invalid
            with self.assertRaises(RuntimeError):
                progress(rows)
            rows[key]["progress"] = prior
