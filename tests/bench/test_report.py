"""Offline publication tests using the same comparison producer as real runs."""

from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import compare
import report
import replay
from test_compare import fake_boot, write_json


def boot(arch, path, image, binary, offsets=False, fragmented=False):
    fake_boot(arch, path, image, binary, offsets, fragmented)
    launch = path / "run/launch.json"
    data = json.loads(launch.read_bytes())
    if arch != "loongarch64":
        data["command"] += ["-cpu", {"riscv64":"rv64","aarch64":"cortex-a72","x86_64":"max"}[arch]]
    data["uefi"] = report.PLATFORMS[arch][1]
    write_json(launch, data)
    bench = path / "bench.json"
    data = json.loads(bench.read_bytes())
    data["idle"]["private"] = str(path)
    data["qemu"] += f" ({path.parents[2]})"
    serial = path / "run/serial.log"
    with serial.open("a") as stream:
        if not (offsets or fragmented) and image.name == "after":
            stream.write("\n" + "GLENDA:COMMIT seq=1 blocks=3\nGLENDA:FLUSH status=0\n" * 33 +
                         "GLENDA:SYNC_STATS count=33 barriers=170 total_ns=100 read_ns=2 "
                         "write_ns=3 flush_ns=90\n")
        elif image.name == "before":
            stream.write("\nGLENDA:TRACE t=1 a=123 b=0x0 c=0x0 d=0xffffffffffffffda\n")
    write_json(path / "run/result.json", dict(returncode=0, serial=compare.digest(serial), layer="c"*64))
    data["checkpoints"] = compare.guest.checkpoints(serial.read_text(), offsets, fragmented)
    write_json(bench, data)


class ReportTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.base = self.root / "comparison"
        self.source = self.base / "comparison.json"
        self.audit = self.root / "main.json"
        for side in compare.SIDES:
            (self.root / side).mkdir()
            (self.root / side / "glenda.img").write_text(side)
        write_json(self.audit, dict(status="pass", boot_count=42, offline_signature_recheck=True,
                                    image=compare.digest(self.root / "after/glenda.img"),
                                    worktree_sha256="b" * 64, acceptance_sha256="c" * 64,
                                    results={a: dict(root="a" * 64) for a in compare.ARCHES}))
        self.measure(self.base)

    def measure(self, path, offsets=False, arches=compare.ARCHES, fragmented=False):
        with patch.object(compare.guest, "run", side_effect=boot), patch.object(
                compare.guest, "compile_workload", side_effect=lambda a, p, offsets, fragmented: p.write_text(a)), \
                redirect_stdout(StringIO()):
            compare.compare(self.root / "before", self.root / "after", path, 2, arches, offsets, fragmented)

    def test_three_isa_audit_and_machine_identity(self):
        base = self.root / "three"
        self.measure(base, arches=compare.THREE)
        data = json.loads(self.audit.read_bytes())
        data["results"]["x86_64"] = dict(root="a" * 64)
        write_json(self.audit, data)
        with self.assertRaises(RuntimeError):
            report.report(base, self.audit)
        data["boot_count"] = 63
        write_json(self.audit, data)
        summary = report.report(base, self.audit)
        self.assertEqual(summary["boot_count"], 12)
        self.assertEqual(summary["arches"]["x86_64"]["identity"]["cpu"], "max")
        launch = base/"x86_64/1/after/run/launch.json"
        row = json.loads(launch.read_bytes())
        row["command"][row["command"].index("-accel")+1] = "kvm"
        write_json(launch, row)
        with self.assertRaises(RuntimeError):
            report.report(base, self.audit)

    def test_four_isa_audit_and_replay(self):
        base = self.root / "four"
        self.measure(base, arches=compare.SUPPORTED)
        data = json.loads(self.audit.read_bytes())
        data["results"].update({a: dict(root="a" * 64) for a in ("x86_64", "loongarch64")})
        data["boot_count"] = 63
        write_json(self.audit, data)
        with self.assertRaises(RuntimeError):
            report.report(base, self.audit)
        data["boot_count"] = 84
        write_json(self.audit, data)
        summary = report.report(base, self.audit)
        self.assertEqual(summary["boot_count"], 16)
        self.assertEqual(summary["arches"]["loongarch64"]["identity"]["cpu"], "la464")
        self.assertNotIn(str(self.root), json.dumps(summary))
        with patch.object(replay, "digest", side_effect=lambda p: "a"*64 if p.name == "system.ext4"
                          else compare.digest(p)):
            result = replay.replay(base, self.root / "before", self.root / "after", self.root)
            self.assertEqual(result["arches"], summary["arches"])
        with self.assertRaises(RuntimeError):
            report.report(self.base, self.audit)
        self.assertFalse(compare.complete_set({"aarch64", "loongarch64"}))
        self.assertFalse(compare.complete_set({*compare.SUPPORTED, "unexpected"}))
        self.assertTrue(compare.complete_set({*compare.ARCHES, "loongarch64"}))

    def test_isolated_single_arch_experiment(self):
        base = self.root / "one"
        self.measure(base, arches=["loongarch64"])
        args = (self.root / "before", self.root / "after", self.root)
        with self.assertRaisesRegex(RuntimeError, "wrong ISA set"):
            replay.replay(base, *args)
        with self.assertRaisesRegex(RuntimeError, "selected ISA"):
            replay.replay(base, *args, only="riscv64")
        with self.assertRaisesRegex(RuntimeError, "selected ISA"):
            replay.replay(self.base, *args, only="aarch64")
        with patch.object(replay, "digest", side_effect=lambda p: "a"*64 if p.name == "system.ext4"
                          else compare.digest(p)):
            result = replay.replay(base, *args, only="loongarch64")
        self.assertEqual(set(result["arches"]), {"loongarch64"})
        self.assertEqual(len(result["arches"]["loongarch64"]["boots"]), 4)
        with self.assertRaises(RuntimeError):
            report.report(base, self.audit)

    def test_loongarch_identity(self):
        backend = compare.guest.backend
        args = ["-cpu", "la464", "-machine", "virt,acpi=on"]
        self.assertEqual(backend("loongarch64", args), compare.guest.BACKEND)
        for bad in (["-cpu", "rv64"], args + ["-enable-kvm"], args + ["-accel", "kvm"],
                    args[:-1] + ["virt,accel=kvm"], args + ["-cpu", "la464"]):
            with self.assertRaises(RuntimeError):
                backend("loongarch64", bad)

    def test_fragmented_replay(self):
        other = self.root / "fragmented"
        self.measure(other, fragmented=True)
        result = report.report(other, self.audit)
        for arch in compare.ARCHES:
            self.assertEqual(result["arches"][arch]["workloads"].keys(), compare.guest.FRAGMENTED.keys())
        args = (other, self.root/"before", self.root/"after", self.root)
        with patch.object(replay, "digest", side_effect=lambda p: "a"*64 if p.name == "system.ext4"
                          else compare.digest(p)):
            self.assertEqual(replay.replay(*args, fragmented=True)["arches"], result["arches"])
            with self.assertRaises(RuntimeError):
                replay.replay(*args)
            path = other/"aarch64/1/before/bench.json"
            data = json.loads(path.read_bytes())
            data["layout"]["fragmented"] = data["layout"]["contiguous"]
            write_json(path, data)
            with self.assertRaisesRegex(RuntimeError, "extent count"):
                replay.replay(*args, fragmented=True)

    def test_offset_export_and_mixed_arches(self):
        other = self.root / "offsets"
        self.measure(other, offsets=True)
        result = report.report(other, self.audit)
        for arch in compare.ARCHES:
            self.assertEqual(result["arches"][arch]["workloads"].keys(), compare.guest.OFFSETS.keys())
        # Both architecture reports are individually consistent, but they ran different suites.
        (other / "riscv64").rename(self.root / "unused")
        (self.base / "riscv64").rename(other / "riscv64")
        mixed = json.loads((other / "comparison.json").read_bytes())
        mixed["arches"]["riscv64"] = json.loads(self.source.read_bytes())["arches"]["riscv64"]
        write_json(other / "comparison.json", mixed)
        with self.assertRaises(RuntimeError):
            report.report(other, self.audit)

    def test_export(self):
        args = [str(self.base), str(self.audit)]
        stdout = StringIO()
        with redirect_stdout(stdout):
            report.main(args)
        result = json.loads(stdout.getvalue())
        self.assertEqual(result["boot_count"], 8)
        self.assertEqual(result["public_sha256"], compare.digest(self.audit))
        self.assertEqual(result["comparison_sha256"], compare.digest(self.source))
        self.assertNotIn(str(self.root), stdout.getvalue())
        self.assertNotIn("command", stdout.getvalue())
        self.assertNotIn("workload_c_sha256", result)
        for arch in compare.ARCHES:
            row = result["arches"][arch]
            self.assertAlmostEqual(row["geomean_speedup"], 2)
            self.assertEqual([b["side"] for b in row["boots"]],
                             ["before", "after", "after", "before"])
            self.assertEqual(row["boots"][0]["enosys"], {"123": 1})
            self.assertEqual(row["boots"][1]["checkpoints"]["barriers"], 170)
        out = self.root / "public.json"
        report.main(args + ["--output", str(out)])
        for path in (out, self.base / "bad.json"):
            with self.assertRaises(SystemExit), redirect_stderr(StringIO()):
                report.main(args + ["--output", str(path)])
        self.assertEqual(out.read_text(), stdout.getvalue())
        self.assertFalse((self.base / "bad.json").exists())

    def reject_changes(self, path, mutations):
        original = path.read_bytes()
        for mutate in mutations:
            data = json.loads(original)
            mutate(data)
            write_json(path, data)
            with self.subTest(mutation=mutate), self.assertRaises(RuntimeError):
                report.report(self.base, self.audit)
        path.write_bytes(original)

    def test_audit(self):
        with self.assertRaisesRegex(RuntimeError, "wrong Alpine public summary"):
            report.report(self.base, self.audit, "0" * 64)
        report.report(self.base, self.audit, compare.digest(self.audit))
        self.reject_changes(self.audit, [
            lambda d: d.update(offline_signature_recheck=1),
            lambda d: d.update(status="fail"),
            lambda d: d.update(image="0" * 64),
            lambda d: d["results"]["riscv64"].update(root="0" * 64),
            lambda d: d.update(acceptance_sha256="bad"),
        ])

    def test_summary(self):
        self.reject_changes(self.source, [
            lambda d: d.update(repetitions=True),
            lambda d: d.update(repetitions=0),
            lambda d: d["arches"].pop("aarch64"),
            lambda d: d["arches"]["riscv64"].update(geomean_speedup=10),
            lambda d: d["arches"]["aarch64"]["boots"][2].update(side="before"),
            lambda d: d["arches"]["aarch64"]["boots"][0].update(path="../other"),
            lambda d: d["arches"]["riscv64"]["boots"][2]["sha256"].update(extra="bad"),
        ])

    def test_unchanged_summary_with_modified_input(self):
        # Whitespace alone preserves the parsed command list but changes its hash.
        path = self.base / "riscv64/2/before/run/input.json"
        with path.open("a") as stream:
            stream.write("\n")
        with self.assertRaisesRegex(RuntimeError, "does not match replay"):
            report.report(self.base, self.audit)

    def test_redirected_evidence(self):
        path = self.base / "aarch64/1/before/bench"
        other = path.rename(self.root / "outside")
        path.symlink_to(other)
        with self.assertRaisesRegex(RuntimeError, "redirected"):
            report.report(self.base, self.audit)

    def test_candidate_enosys(self):
        run = self.base / "riscv64/2/after/run"
        serial = run / "serial.log"
        with serial.open("a") as stream:
            stream.write("GLENDA:TRACE t=1 a=287 b=0x0 c=0x0 d=0xffffffffffffffda\n")
        write_json(run / "result.json", dict(returncode=0, serial=compare.digest(serial), layer="c"*64))
        with self.assertRaisesRegex(RuntimeError, "candidate ENOSYS"):
            report.report(self.base, self.audit)


if __name__ == "__main__":
    unittest.main()
