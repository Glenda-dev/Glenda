import copy
import unittest

import evidence
from remap_report import check_mapping, matrix


class TestDelayedMap(unittest.TestCase):
    def test_old_command_is_not_a_new_binding(self):
        proof = dict(methods=[60, 61], old=3, new=6, offsets=[32768, 40960],
                     op=[7, 288230376151720962])
        m = dict(allocations=4, removals=1, last_sequence=6, live_bytes=12288,
                 live_extents=3, peak_bytes=12288, addresses=[4096, 8192, 12288, 8192, 8192],
                 replacements=[proof])
        check_mapping(m, 7)
        for key, value in (("old", 4), ("new", 5), ("methods", [61, 61]),
                           ("offsets", [32768, 32768]), ("op", [7, proof["op"][1] + 1]),
                           ("op", [8, proof["op"][1]])):
            with self.subTest(changed=key), self.assertRaises(ValueError):
                check_mapping(dict(m, replacements=[dict(proof, **{key: value})]), 7)
        with self.assertRaises(ValueError):
            check_mapping(dict(m, addresses=[4096, 8192, 12288, 8192, 16384]), 7)

    def test_matrix_pairs(self):
        rows = [dict(arch=isa, profile=profile, plan=isa, kernel="k", binaries="b", build="c",
                     app=(isa, profile), inputs=(isa, profile)) for isa in evidence.ISAS for profile in (0, 1)]
        matrix(rows)
        for key, value in (("profile", 0), ("app", rows[0]["app"]), ("plan", "other"),
                           ("kernel", "other"), ("binaries", "other"), ("build", "other")):
            with self.subTest(changed=key), self.assertRaises(ValueError):
                changed = copy.deepcopy(rows)
                changed[1][key] = value
                matrix(changed)
