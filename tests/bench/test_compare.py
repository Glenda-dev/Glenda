"""Exercise comparison and artifact validation without booting QEMU."""

from contextlib import redirect_stdout
from io import StringIO
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import compare
from compare import digest, guest


def write_json(path, data):
    path.write_text(json.dumps(data))


def transcript(ns, offsets=False, fragmented=False):
    lines = [f"GLENDA_BENCH {name} {i} {count} {size} {count * (ns + i - 2)}"
             for name, (count, size) in guest.cases_for(offsets, fragmented).items() for i in range(5)]
    return "\n".join(lines + ["GLENDA_BENCH_DONE", "GLENDA:ENVIRONMENT_REAPED"])


def layout():
    header = "Level Entries       Logical      Physical Length Flags\n"
    return dict(layer="c"*64, contiguous=header+" 0/ 0 1/ 1 0 - 15 200 - 215 16 \n",
                fragmented=header+"".join(f" 1/ 1 {i+1}/ 16 {i} - {i} {100+2*i} - {100+2*i} 1 \n"
                                          for i in range(16)))


def fake_boot(arch, path, image, binary, offsets=False, fragmented=False):
    path.mkdir(parents=True)
    (path / "bench").write_bytes(binary.read_bytes())
    run = path / "run"
    run.mkdir()
    ns = int(path.parent.name) * (20 if image.name == "before" else 10)
    bench = transcript(ns, offsets, fragmented).split("GLENDA:ENVIRONMENT_REAPED")[0] + "G_0123456789=0\n"
    sleep = "G_9876543210=0\n"
    serial = bench + sleep + "GLENDA:ENVIRONMENT_REAPED\n"
    if offsets or fragmented:
        serial += ("GLENDA:COMMIT seq=1 blocks=3\nGLENDA:FLUSH status=0\n" * 2 +
                   "GLENDA:SYNC_STATS count=2 barriers=11 total_ns=100 read_ns=2 write_ns=3 flush_ns=90\n")
    (run / "serial.log").write_text(serial)
    write_json(run / "result.json", dict(returncode=0, serial=digest(run / "serial.log"), layer="c"*64))
    write_json(run / "input.json", [
        dict(data=r"/bench; printf '\n%s=%s\n' G_0123456789 " + '"$?"\n', offset=0),
        dict(data=r"sleep 3; printf '\n%s=%s\n' G_9876543210 " + '"$?"\n', offset=len(bench)),
        dict(data="exit 0\n", offset=len(bench) + len(sleep))])
    command = [f"qemu-system-{arch}", "-machine", "virt", "-smp", "1", "-m", "2048",
               f"if=pflash,format=raw,file={path}/vars.fd",
               f"if=none,format=raw,readonly=on,id=esp,file={image}/glenda.img",
               f"if=none,format=raw,id=root,file={path}/bench.ext4"]
    if arch == "loongarch64":
        command += ["-cpu", "la464"]
    if arch == "x86_64":
        command[command.index("-machine")+1] = "q35"
        command += ["-accel", "tcg"]
    sha = digest(image / "glenda.img")
    write_json(run / "launch.json", dict(arch=arch, image=sha, command=command, uefi="BOOT"))
    write_json(path / "bench.json", dict(
        arch=arch, image_sha256=sha, fixture_sha256="a" * 64, binary_sha256=digest(binary),
        qemu="QEMU emulator version 1", backend=guest.backend(arch, command), clock="CLOCK_MONOTONIC",
        idle=dict(cpu_ticks=3, wall_ns=3000000000, clk_tck=100, host_core_percent=1),
        results=guest.parse_results(serial, offsets, fragmented), **({"layout": layout()} if fragmented else {})))


class ComparisonTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.base = Path(directory.name)
        for side in compare.SIDES:
            folder = self.base / side
            folder.mkdir()
            (folder / "glenda.img").write_text(side)
        self.output = self.base / "output"
        self.arch = "aarch64"

    def measure(self, n=1, offsets=False, fragmented=False):
        with redirect_stdout(StringIO()), patch.object(guest, "run", side_effect=fake_boot), patch.object(
                guest, "compile_workload", side_effect=lambda arch, path, offsets, fragmented: path.write_text(arch)):
            return compare.compare(self.base / "before", self.base / "after",
                                   self.output, n, [self.arch], offsets, fragmented)["arches"][self.arch]

    def test_alternation_and_summary(self):
        report = self.measure(3)
        self.assertEqual([b["side"] for b in report["boots"]],
                         ["before", "after", "after", "before", "before", "after"])
        self.assertAlmostEqual(report["geomean_speedup"], 2)
        self.assertEqual(report["sleep_3_host_core_percent"]["after"]["median"], 1)
        workloads = report["workloads"]
        self.assertEqual(len(workloads), 13)
        self.assertIsNone(workloads["getpid"]["after"]["mib_s"])
        row = workloads["pipe_4k"]
        self.assertEqual(row["before"]["ns_per_op"],
                         dict(median=40, min=20, max=60, boots=[20, 40, 60]))
        self.assertEqual(row["after"]["mib_s"]["median"], 4096 * 1e9 / 20 / 2**20)
        self.assertEqual(row["throughput_ratio"], 2)
        for boot in report["boots"]:
            for name, sha in boot["sha256"].items():
                self.assertEqual(sha, digest(self.output / boot["path"] / name))
        with self.assertRaises(FileExistsError):
            self.measure()

    def test_fragmented(self):
        result = self.measure(fragmented=True)
        self.assertEqual(result["workloads"].keys(), guest.FRAGMENTED.keys())
        self.assertEqual([b["checkpoints"]["count"] for b in result["boots"]], [2, 2])
        text = transcript(10, fragmented=True)
        for bad in (text.replace("128 65536", "64 65536", 1), transcript(10), transcript(10, True)):
            with self.assertRaises(RuntimeError):
                guest.parse_results(bad, fragmented=True)
        with self.assertRaises(RuntimeError):
            guest.checkpoints(text, fragmented=True)
        original = layout()
        for key, old, new in (("layer", "c", "d"), ("fragmented", "1/ 1", "0/ 0"),
                              ("fragmented", "102 - 102", "101 - 101"),
                              ("fragmented", "102 - 102", "200 - 200"),
                              ("fragmented", "1 - 1 ", "2 - 2 "),
                              ("fragmented", " 1 \n", " 1 Uninit\n"),
                              ("contiguous", "200 - 215", "200 - 214")):
            with self.subTest(old=old), self.assertRaises(RuntimeError):
                guest.verify_layout(original | {key: original[key].replace(old, new, 1)}, original["layer"])

    def test_offsets(self):
        report = self.measure(offsets=True)
        self.assertEqual(report["workloads"].keys(), guest.OFFSETS.keys())
        self.assertEqual(len(report["workloads"]), 16)
        self.assertEqual(report["workloads"]["pwrite_off7"]["throughput_ratio"], 2)
        self.assertEqual([b["checkpoints"]["count"] for b in report["boots"]], [2, 2])
        text = transcript(10, True)
        for bad in (text.split("\n", 1)[1], text.replace("64 65536", "128 65536", 1),
                    text.replace("pread_off0", "getpid"), transcript(10)):
            with self.assertRaises(RuntimeError):
                guest.parse_results(bad, True)
        with self.assertRaises(RuntimeError):
            guest.parse_results(text)
        with self.assertRaises(RuntimeError):
            guest.checkpoints(text, True)
        serial = (self.output / self.arch / "1/after/run/serial.log").read_text()
        with self.assertRaises(RuntimeError):
            guest.checkpoints(serial.replace("count=2", "count=3"), True)
        with self.assertRaises(RuntimeError):
            guest.checkpoints(serial)

    def test_reject_mixed_boot_suites(self):
        self.measure(offsets=True)
        root = self.output / self.arch / "1"
        (root / "before").rename(self.base / "unused")
        fake_boot(self.arch, root / "before", self.base / "before",
                  self.output / f"bench-{self.arch}")
        boots = [(side, root / side) for side in compare.SIDES]
        for offsets in (False, True):
            with self.assertRaises(RuntimeError):
                compare.summarize(self.arch, boots, root, offsets)

    def test_mismatched_identity_or_results(self):
        self.measure()
        root = self.output / self.arch / "1"
        after = root / "after"

        def review():
            return compare.summarize(self.arch, [(s, root / s) for s in compare.SIDES], root)

        for name, mutate in (
            ("bench.json", lambda d: d.update(fixture_sha256="b" * 64)),
            ("bench.json", lambda d: d.update(qemu="QEMU emulator version 2")),
            ("bench.json", lambda d: d.update(backend="other")),
            ("bench.json", lambda d: d["results"].pop("getpid")),
            ("bench.json", lambda d: d["results"]["fstat"]["samples"][0].pop()),
            ("run/launch.json", lambda d: d.update(image="c" * 64)),
            ("run/launch.json", lambda d: d["command"].append("-no-reboot")),
            ("run/input.json", lambda d: d[0].update(offset=d[1]["offset"])),
            ("run/input.json", lambda d: d[1].update(data="sleep 3; exit 1\n")),
            ("run/result.json", lambda d: d.update(serial="d" * 64)),
        ):
            path = after / name
            original = path.read_text()
            data = json.loads(original)
            mutate(data)
            write_json(path, data)
            with self.subTest(data=name, mutation=mutate), self.assertRaises(RuntimeError):
                review()
            path.write_text(original)
        (after / "bench").write_bytes(b"other workload")
        with self.assertRaisesRegex(RuntimeError, "PIE"):
            review()

    def test_reject_invalid_transcript(self):
        text = transcript(10)
        for field in ("getpid", "0 3000 0", "3000 0", "24000", "GLENDA_BENCH_DONE"):
            with self.subTest(field=field), self.assertRaises(RuntimeError):
                guest.parse_results(text.replace(field, "0", 1))

    def test_unimplemented_syscall_fallback(self):
        self.measure()
        root = self.output / self.arch / "1"
        boots = [(s, root / s) for s in compare.SIDES]
        for side, path in boots:
            serial = path / "run/serial.log"
            with serial.open("ab") as stream:
                stream.write(b"\nGLENDA:TRACE t=1 a=287 b=0x0 c=0x0 d=0xffffffffffffffda\r\n")
            write_json(path / "run/result.json", dict(returncode=0, serial=digest(serial)))
            if side == "before":
                row = compare.summarize(self.arch, boots, root)
                self.assertEqual(row["boots"][0]["enosys"], {287: 1})
            else:
                with self.assertRaisesRegex(RuntimeError, "candidate ENOSYS"):
                    compare.summarize(self.arch, boots, root)

    def test_nonzero_guest_status_even_with_all_samples(self):
        self.measure()
        path = self.output / self.arch / "1/after"
        log = path / "run/serial.log"
        original = log.read_bytes()
        for tag in (b"G_0123456789", b"G_9876543210"):
            log.write_bytes(original.replace(tag + b"=0", tag + b"=1"))
            write_json(path / "run/result.json", dict(returncode=0, serial=digest(log)))
            with self.assertRaisesRegex(RuntimeError, "failed workload or idle"):
                compare.read_boot(self.arch, path, self.output)

    def test_checkpoint_timers(self):
        serial = ("GLENDA:COMMIT seq=1 blocks=3\r\nGLENDA:FLUSH status=0\r\n" * 33 +
                  "GLENDA:SYNC_STATS count=33 barriers=166 total_ns=100 read_ns=2 write_ns=3 flush_ns=90\r\n")
        self.assertEqual(guest.checkpoints(serial)["flush_percent"], 90)
        self.assertEqual(guest.checkpoints(serial.replace("166", "198"))["barriers"], 198)
        self.assertIsNone(guest.checkpoints(transcript(10)))
        for bad in (serial + serial, serial.replace("166", "165"), serial.replace("100", "94"),
                    serial.replace("COMMIT", "MISSING", 1), serial.replace("33", "32")):
            with self.assertRaises(RuntimeError):
                guest.checkpoints(bad)


if __name__ == "__main__":
    unittest.main()
