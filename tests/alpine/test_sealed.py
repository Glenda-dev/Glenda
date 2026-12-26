"""Sealed product and cross-run isolation tests. No guests or network needed."""
from copy import deepcopy
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import sealed
from accept import write


H = "a"*64
ARCHES = sorted(sealed.ARCHES)


class SealedTests(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.image = self.root/"guest media"
        (self.image/"bin").mkdir(parents=True)
        self.evidence = self.root/"builder.json"
        self.product = dict(image=H, manifest=H, catalog=dict(sha256=H, modules=list(range(24))),
                            platform="test", resolved=list(range(27)),
                            slices={a:dict(loader_sha256=H) for a in ARCHES},
                            products={a:dict(elfs={"system/kernel.elf": H} |
                                                  {str(n):H for n in range(24)}) for a in ARCHES})
        write(self.root/"product.json", self.product)
        self.sha = sealed.digest(self.root/"product.json")
        attempt = dict(arch="aarch64", workload="glenda", commit="d"*40, build_exit=0,
                       report=H, log=H, git_log=H, serial=H, bootstrap="b"*64, before_fsck=H, after_fsck=H)
        product = dict(image=H, manifest=H, kernel_fatelf=H, modules=24, routes=27, input_files=1,
                       guest_script_sha256=H, guest_verified_inputs=True, stopped_inputs_rechecked=False,
                       input_manifest_sha256=H, reboots={a:dict(root=H, after=H, boot=str(ARCHES.index(a))*64, fsck=H,
                                                              kernel=H, loader=H) for a in ARCHES})
        self.builder = dict(format="glenda-builder-evidence-2", remote=sealed.REMOTE,
                            source_tree="c"*40, source_files=485,
                            stopped_volume_rechecked=True, product_sha256=self.sha,
                            attempts=[attempt | dict(build_exit=1, report="e"*64, serial="f"*64), attempt], product=product)
        write(self.evidence, self.builder)
        self.args = [self.image, self.evidence, sealed.digest(self.evidence)]
        self.source = sealed.validate(self.builder, self.product)
        self.main = dict(status="pass", boot_count=63, live=True, offline_signature_recheck=True,
                         same_revision=True, product_sha256=self.sha, platform="test", image=H,
                         manifest=H, results=dict.fromkeys(ARCHES), worktree_sha256=H,
                         commit="e"*40, modified=False, acceptance_sha256=H)
        self.extra = dict(status="pass", boot_count=30, public_sha256=H, image=H, manifest=H,
                          results=dict.fromkeys(ARCHES))

    def test_builder_chain_and_reboots(self):
        for path, bad in [
            (("format",), "glenda-builder-evidence-1"),
            (("source_tree",), "not-a-tree"), (("source_files",), True), (("source_files",), 0),
            (("attempts",), []),
            (("attempts", 0, "report"), H), (("attempts", 0, "serial"), H),
            (("product", "reboots", ARCHES[1], "boot"), "0"*64),
            (("stopped_volume_rechecked",), False), (("remote",), "other"),
            (("attempts", 0, "commit"), "c"*40), (("attempts", 0, "build_exit"), 0),
            (("attempts", 1, "build_exit"), 2), (("attempts", 1, "workload"), "linux"),
            (("attempts", 1, "bootstrap"), H), (("attempts", 1, "log"), "bad"),
            (("product", "guest_verified_inputs"), False),
            (("product", "stopped_inputs_rechecked"), True),
            (("product", "guest_script_sha256"), "bad"),
            (("product", "reboots"), {}), (("product", "image"), "0"*64),
            (("product", "reboots", "x86_64", "kernel"), "f"*64),
            (("product", "reboots", "riscv64", "loader"), "f"*64),
        ]:
            with self.subTest(path=path):
                candidate = deepcopy(self.builder)
                item = candidate
                for key in path[:-1]:
                    item = item[key]
                item[path[-1]] = bad
                with self.assertRaises(ValueError):
                    sealed.validate(candidate, self.product)

    def test_interrupted_attempts(self):
        failed, final = self.builder["attempts"]
        failed.update(build_exit=255)
        self.assertEqual(sealed.validate(self.builder, self.product), self.source)
        stopped = dict(interrupted=True, returncode=-9, stopped_fsck=H)
        first = failed | stopped
        del first["after_fsck"]
        second = first | dict(report="1"*64, serial="2"*64, recovered_from=first["report"])
        recovered = final | dict(recovered_from=second["report"])
        chain = [first, second, recovered]
        self.assertEqual(sealed.validate(self.builder | dict(attempts=chain), self.product), self.source)
        for i, key, value in [
            (0, "interrupted", 1), (0, "interrupted", False), (0, "returncode", -9.0),
            (0, "returncode", 0), (0, "build_exit", 1), (0, "stopped_fsck", "bad"),
            (0, "stopped_fsck", None), (0, "after_fsck", H), (0, "recovered_from", None),
            (2, "recovered_from", first["report"]), (2, "interrupted", True),
            (2, "returncode", -9), (2, "stopped_fsck", H),
        ]:
            with self.subTest(i=i, key=key, value=value), self.assertRaises(ValueError):
                rows = deepcopy(chain)
                rows[i][key] = value
                sealed.validate(self.builder | dict(attempts=rows), self.product)
        for key in (*stopped, "recovered_from", "after_fsck"):
            with self.subTest(missing=key), self.assertRaises(ValueError):
                rows = deepcopy(chain)
                del rows[2 if key == "after_fsck" else 1][key]
                sealed.validate(self.builder | dict(attempts=rows), self.product)

    def test_media_requires_own_products_and_trusted_digest(self):
        with patch.object(sealed.accept.media, "media_arches"), \
             patch.object(sealed.accept, "inspect", return_value=self.product) as inspect:
            self.assertEqual(sealed.inspect(self.args)["product_commit"], "d"*40)
            self.product["platform"] = "other"
            with self.assertRaises(ValueError):
                sealed.inspect(self.args)
            inspect.reset_mock()
            (self.image/"bin").rmdir()
            with self.assertRaises(ValueError):
                sealed.inspect(self.args)
            (self.image/"bin").symlink_to(self.root)
            with self.assertRaises(ValueError):
                sealed.inspect(self.args)
            self.evidence.write_bytes(self.evidence.read_bytes()+b" ")
            with self.assertRaises(ValueError):
                sealed.inspect(self.args)
            inspect.assert_not_called()

    def test_main_keeps_live_and_rechecks_image(self):
        args = SimpleNamespace(arch=ARCHES, sealed=self.args, offline=True)
        with patch.object(sealed, "inspect", side_effect=[self.source, {}]), \
             patch.object(sealed.subprocess, "run") as run:
            with self.assertRaises(ValueError):
                sealed.run(args)
            cmd = run.call_args.args[0]
            self.assertTrue(run.call_args.kwargs["check"])
            self.assertIn("--live", cmd)
            self.assertIn("--offline", cmd)
            self.assertEqual(cmd[cmd.index("--image")+1], self.image)
            self.assertEqual(cmd.count("--arch"), 3)
            args.arch = ARCHES[:2]
            with self.assertRaises(ValueError):
                sealed.run(args)
            run.assert_called_once()

    def test_xtask_explicit_four_presets(self):
        args = SimpleNamespace(arch=sorted(sealed.FOUR), sealed=self.args, offline=True)
        with patch.object(sealed, "inspect", return_value=self.source) as inspect, \
             patch.object(sealed.subprocess, "run") as run:
            sealed.run(args)
            self.assertEqual(inspect.call_count, 2)
            inspect.assert_called_with(args.sealed, sealed.FOUR)
            self.assertEqual(run.call_args.args[0].count("--arch"), 4)
            for bad in (["loongarch64", *ARCHES[:2]], args.arch + ["loongarch64"]):
                args.arch = bad
                with self.assertRaises(sealed.Invalid):
                    sealed.run(args)
            run.assert_called_once()

    def test_split_revision_and_batch(self):
        result = sealed.bind(self.source, self.main, self.extra, H, H)
        self.assertEqual((result["source_tree"], result["source_files"]), ("c"*40, 485))
        self.assertEqual((result["product_commit"], result["harness_commit"], result["boot_count"]),
                         ("d"*40, "e"*40, 93))
        for bad in (dict(platform="other"), dict(boot_count=62), dict(live=False),
                    dict(offline_signature_recheck=False), dict(same_revision=False)):
            with self.assertRaises(ValueError):
                sealed.bind(self.source, self.main | bad, self.extra, H, H)
        for bad in (dict(public_sha256="0"*64), dict(boot_count=29), dict(manifest="0"*64)):
            with self.assertRaises(ValueError):
                sealed.bind(self.source, self.main, self.extra | bad, H, H)

    def test_replay_requires_authenticated_main_and_matching_supplement(self):
        public = self.root/"main-public.json"
        write(public, self.main)
        anchor = sealed.digest(public)
        self.extra["public_sha256"] = anchor
        write(self.root/"supplement-public.json", self.extra)
        with patch.object(sealed.audit, "audit", return_value=self.main) as main, \
             patch.object(sealed.supplement, "audit", return_value=self.extra) as extra:
            sealed.review(self.root, self.source, anchor, True)
            main.assert_called_once_with(self.root/"main", H, authenticate=True)
            extra.assert_called_once_with(self.root/"supplement", public, anchor)
            extra.return_value = self.extra | dict(evidence_sha256="f"*64)
            with self.assertRaises(ValueError):
                sealed.review(self.root, self.source, anchor, True)
            main.return_value = self.main | dict(evidence_sha256="f"*64)
            with self.assertRaises(ValueError):
                sealed.review(self.root, self.source, anchor, True)


if __name__ == "__main__":
    unittest.main()
