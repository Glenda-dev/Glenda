"""Coverage must be complete across all roots of a mixed boot disk."""
from copy import deepcopy
from unittest import TestCase

import mixed


class MixedCoverage(TestCase):
    def test_missing_duplicate_or_partial_suite(self):
        report = dict(status="pass", live=True, physical="not-run", same_revision=True, boot_count=21,
                      revision=dict(commit="a"*40, modified=False),
                      tests={"aarch64": {k: dict(status="pass") for k in mixed.TESTS}})
        machines = {"aarch64", "x86_64"}
        others = {"x86_64"}
        mixed.coverage(report, others, machines)
        for missing, slices in [(set(), machines), (machines, machines), (others, machines | {"riscv64"}),
                                ({"fake", "x86_64"}, machines | {"fake"})]:
            with self.assertRaises(ValueError):
                mixed.coverage(report, missing, slices)
        broken = deepcopy(report)
        del broken["tests"]["aarch64"]["N2"]
        for invalid in (broken, report | {"boot_count": 20}, report | {"live": False},
                        report | {"same_revision": False}, report | {"revision": {"modified": True}}):
            with self.assertRaises(ValueError):
                mixed.coverage(invalid, others, machines)
