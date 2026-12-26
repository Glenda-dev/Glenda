"""Synthetic single-image benchmark replay tests. No QEMU or private captures."""
import unittest

import rounds
from test_compare import transcript


def stream():
    def trace(code, value):
        return f"GLENDA:TRACE t=1 a={code} b=0x{value:x} c=0x0 d=0x0\n".encode()
    raw = b"GLENDA:ENTRY\n" + b"".join(trace(1020, key) for key in rounds.AUX)
    raw += trace(1001, 1) + trace(1002, 1) + trace(1000, 96)
    inputs = []
    for cmd in ("/bench", "sleep 3", "exit 0"):
        inputs.append(dict(offset=len(raw), data=cmd + "\n"))
        raw += ("/ # " + cmd + "\n").encode()
    raw += trace(1003, 1)
    raw += b"GLENDA:FLUSH status=0\nGLENDA:MEMORY_RETURNED bytes=1\nGLENDA:ENVIRONMENT_REAPED\n"
    return raw, inputs


class RoundTests(unittest.TestCase):
    def test_pid_one_and_exit(self):
        raw, inputs = stream()
        self.assertEqual(rounds.check_serial("riscv64", raw, inputs), 22)
        for a, b in ((b"a=1003", b"a=1002"), (b"t=1", b"t=2"), (b"status=0", b"status=1"),
                     (b"sleep 3", b"sleep 4"), (b"a=1000", b"a=0000"), (b"0x60", b"0x61")):
            with self.assertRaises(RuntimeError):
                rounds.check_serial("riscv64", raw.replace(a, b), inputs)

    def test_rseq_boot(self):
        raw, inputs = stream()
        pos = raw.index(b"GLENDA:TRACE t=1 a=1020 b=0x0 ")
        extra = (b"GLENDA:TRACE t=1 a=1020 b=0x1b c=0x1c d=0x0\n"
                 b"GLENDA:TRACE t=1 a=1020 b=0x1c c=0x20 d=0x0\n")
        for row in inputs:
            row["offset"] += len(extra)
        raw = raw[:pos] + extra + raw[pos:]
        self.assertEqual(rounds.check_serial("loongarch64", raw, inputs, rseq=True), 24)
        with self.assertRaises(RuntimeError):
            rounds.check_serial("riscv64", raw, inputs)
        for old, new in ((b"c=0x20", b"c=0x10"), (b"c=0x1c", b"c=0x20"), (b"b=0x1b", b"b=0x1c")):
            with self.assertRaises(RuntimeError):
                rounds.check_serial("loongarch64", raw.replace(old, new), inputs, rseq=True)

    def test_wrong_manifest_acceleration_and_media(self):
        cmd = ["-machine", "q35", "-cpu", "max", "-accel", "tcg", "-m", "2048", "-smp", "1",
               "-drive", "fw", "-drive", "vars", "-drive", "if=none,format=raw,readonly=on,id=esp,file=img",
               "-drive", "root"]
        launch = dict(command=cmd, manifest="abc", uefi="BOOTX64.EFI")
        rounds.check_media("x86_64", launch, "img", "abc")
        for disk, manifest in (("bad", "abc"), ("img", "wrong")):
            with self.assertRaises(RuntimeError):
                rounds.check_media("x86_64", launch, disk, manifest)
        cmd[5] = "kvm"
        with self.assertRaises(RuntimeError):
            rounds.check_media("x86_64", launch, "img", "abc")

    def test_two_stage_medians(self):
        runs = [dict(results=rounds.compare.guest.parse_results(transcript(ns))) for ns in (100, 30, 90)]
        rows = rounds.measurements(runs)
        self.assertEqual(len(rows), 13)
        for name, row in rows.items():
            self.assertEqual(row["boot_median_ns_per_op"], [100, 30, 90])
            self.assertEqual(row["median_ns_per_op"], 90)
            self.assertEqual(row["samples_total_ns"][0], [row["operations"]*i for i in range(98, 103)])

    def test_balanced_rounds(self):
        for targets in (rounds.ARCHES, rounds.compare.SUPPORTED):
            orders = [targets[i:] + targets[:i] for i in range(len(targets))]
            rounds.check_orders(orders, targets)
            for bad in (orders[:-1], orders[:-1] + [orders[0]], orders[:-1] + [orders[-1][:-1]]):
                with self.assertRaises(RuntimeError):
                    rounds.check_orders(bad, targets)

    def test_log_mismatch(self):
        case = dict(results=rounds.compare.guest.parse_results(transcript(100)), idle=dict(host_core_percent=2))
        records = dict.fromkeys(rounds.ARCHES, case)
        lines = []
        for arch in rounds.ARCHES:
            lines.append("e2fsck test")
            for name, data in case["results"].items():
                suffix = f" {data['mib_s']:.2f} MiB/s" if data["mib_s"] else ""
                lines.append(f"{arch} {name} 0.100 us/op" + suffix)
            lines.append(f"{arch} sleep 3 2.00% host CPU")
        log = "\n".join(lines)
        self.assertEqual(rounds.round_order(log, records), list(rounds.ARCHES))
        four = rounds.compare.SUPPORTED
        full = log + "\n" + "\n".join(lines[:len(case["results"]) + 2]).replace("aarch64", "loongarch64")
        all_records = dict.fromkeys(four, case)
        self.assertEqual(rounds.round_order(full, all_records, four), list(four))
        with self.assertRaises(RuntimeError):
            rounds.round_order(log, all_records, four)
        with self.assertRaises(RuntimeError):
            rounds.round_order(full, all_records)
        for bad in (log + "\nerror", log.replace("0.100", "0.101"), log.replace("aarch64", "riscv64")):
            with self.assertRaises(RuntimeError):
                rounds.round_order(bad, records)


if __name__ == "__main__":
    unittest.main()
