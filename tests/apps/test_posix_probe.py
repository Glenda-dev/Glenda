"""Require complete statx phase results even if the guest printed the final marker."""
import unittest

from posix_probe import check_statx


class StatxEvidence(unittest.TestCase):
    phases = ("STATX_FLAGS_PASS", "STATX_PATHS_PASS", "STATX_TMPFS_PASS",
              "STATX_BIND_PASS", "STATX_ANON_PASS", "STATX_PASS")

    def test_complete(self):
        check_statx("\r\n".join(("/statx --private-guest", *self.phases, "")))

    def test_missing_or_duplicate(self):
        for i, phase in enumerate(self.phases):
            with self.subTest(phase=phase):
                for repeat in (0, 2):
                    lines = self.phases[:i] + (phase,) * repeat + self.phases[i + 1:]
                    with self.assertRaisesRegex(RuntimeError, "statx evidence"):
                        check_statx("\n".join(lines))

    def test_unexpected_order_or_result(self):
        for lines in (tuple(reversed(self.phases)), (*self.phases, "STATX_FAIL")):
            with self.assertRaisesRegex(RuntimeError, "statx evidence"):
                check_statx("\n".join(lines))


if __name__ == "__main__":
    unittest.main()
