"""Synthetic data only. Exercise real sealed.inspect/validate/review/bind and pins."""
import json
import unittest
from unittest.mock import patch

import glenda_matrix as matrix
import test_sealed
from glenda_matrix import sealed

ARCHES = sorted(sealed.ARCHES)


class Matrix(unittest.TestCase):
    def setUp(self):
        self.media, self.main, self.extra = {}, {}, {}
        for obj, name, fn in [
            (sealed.accept.media, "media_arches", lambda path: ARCHES),
            (sealed.accept, "inspect", lambda path, arches: self.media[path]),
            (sealed.audit, "audit", lambda path, pin, authenticate: self.main[path.parent]),
            (sealed.supplement, "audit", lambda path, public, pin: self.extra[path.parent]),
        ]:
            mock = patch.object(obj, name, side_effect=fn)
            mock.start()
            self.addCleanup(mock.stop)
        self.runs = [self.make(i) for i in range(3)]

    def make(self, i, change=None, *, four=False):
        case = test_sealed.SealedTests()
        self.addCleanup(case.doCleanups)
        case.setUp()
        root = case.root
        builder = case.builder
        p = builder["product"]
        targets = sealed.FOUR if four else sealed.ARCHES
        if four:
            arch = "loongarch64"
            for section in (case.product["products"], case.product["slices"], p["reboots"]):
                section[arch] = section[ARCHES[0]].copy()
            for summary, count in ((case.main, 84), (case.extra, 40)):
                summary.update(boot_count=count, results=dict.fromkeys(targets))
        def h(n):
            return f"{100*i+n:064x}"
        p["image"] = case.product["image"] = case.main["image"] = case.extra["image"] = h(1)
        for n, arch in enumerate(sorted(targets)):
            p["reboots"][arch]["boot"] = h(n+2)
        for n, attempt in enumerate(builder["attempts"]):
            attempt.update(arch=(*ARCHES, "loongarch64")[i], report=h(6+n), serial=h(8+n))
        if change:
            change(case)
        self.media[case.image] = case.product
        self.main[root], self.extra[root] = case.main, case.extra
        def save(path, obj):
            test_sealed.write(path, obj)
            return sealed.digest(path)
        builder["product_sha256"] = case.main["product_sha256"] = save(root/"product.json", case.product)
        pin = save(case.evidence, builder)
        source = sealed.validate(builder, case.product, targets) | dict(builder_evidence_sha256=pin)
        main_pin = case.extra["public_sha256"] = save(root/"main-public.json", case.main)
        extra_pin = save(root/"supplement-public.json", case.extra)
        record = sealed.bind(source, case.main, case.extra, main_pin, extra_pin)
        return [case.image, case.evidence, pin, root, save(root/"sealed-public.json", record)]

    def test_complete(self):
        result = matrix.aggregate(self.runs)
        self.assertEqual(result, matrix.aggregate(self.runs[::-1]))
        self.assertEqual((result["product_reboots"], result["main_boots"], result["supplement_boots"]),
                         (9, 189, 90))
        for _, _, _, batch, _ in self.runs:
            self.assertNotIn(str(batch), json.dumps(result))

    def test_four_target_matrices(self):
        runs = [self.make(i, four=True) for i in range(4)]
        for count in (3, 4):
            result = matrix.aggregate(runs[:count], four_targets=True, four_builders=count == 4)
            self.assertEqual((result["product_reboots"], result["main_boots"], result["supplement_boots"]),
                             (4*count, 84*count, 40*count))
        for bad in (self.runs, runs[1:], runs[:2]+runs[:1], runs):
            with self.assertRaises(sealed.Invalid):
                matrix.aggregate(bad, four_targets=True)
        with self.assertRaises(sealed.Invalid):
            matrix.aggregate(runs[:3])
        with self.assertRaises(sealed.Invalid):
            matrix.aggregate(runs[:3], four_targets=True, four_builders=True)
        with self.assertRaises(sealed.Invalid):
            matrix.aggregate(runs, four_builders=True)
        self.extra[runs[0][3]]["boot_count"] = 30
        with self.assertRaises(sealed.Invalid):
            matrix.aggregate(runs, four_targets=True, four_builders=True)

    def test_cross_build_mismatch(self):
        for change in (
            lambda c: [a.update(commit="a"*40) for a in c.builder["attempts"]],
            lambda c: c.builder.update(source_tree="a"*40),
            lambda c: c.builder["product"].update(input_manifest_sha256="b"*64),
            lambda c: c.builder["product"].update(guest_verified_inputs=False, stopped_inputs_rechecked=True),
            lambda c: c.builder["product"]["reboots"][ARCHES[1]].update(boot=f"{3:064x}"),
            lambda c: c.builder["attempts"][0].update(bootstrap=f"{1:064x}"),
        ):
            run = self.make(2, change)
            with self.assertRaises(sealed.Invalid):
                matrix.aggregate(self.runs[:2]+[run])

    def test_missing_or_reused_builder(self):
        for runs in [self.runs[:2], self.runs[:2]+self.runs[:1]]:
            with self.assertRaises(sealed.Invalid):
                matrix.aggregate(runs)

    def test_mixed_pins_or_batch(self):
        for index in (2, 3, 4):
            run = self.runs[0].copy()
            run[index] = self.runs[1][index]
            with self.assertRaises(sealed.Invalid):
                matrix.aggregate([run]+self.runs[1:])

    def test_reused_image(self):
        def duplicate(case):
            for product in (case.builder["product"], case.product, case.main, case.extra):
                product["image"] = self.media[self.runs[0][0]]["image"]
        run = self.make(2, duplicate)
        with self.assertRaises(sealed.Invalid):
            matrix.aggregate(self.runs[:2]+[run])

    def test_wrong_batch_with_valid_pin(self):
        run = self.runs[0][:3] + self.runs[1][3:]
        with self.assertRaises(sealed.Invalid):
            matrix.aggregate([run]+self.runs[1:])

    def test_incomplete_target(self):
        del self.media[self.runs[0][0]]["slices"][ARCHES[0]]
        with self.assertRaises(sealed.Invalid):
            matrix.aggregate(self.runs)

    def test_failed_replay(self):
        self.extra[self.runs[1][3]]["boot_count"] = 29
        with self.assertRaises(sealed.Invalid):
            matrix.aggregate(self.runs)


if __name__ == "__main__":
    unittest.main()
