"""Reject stale or fabricated AP acknowledgements in Q35 diagnostic logs."""

import argparse
import unittest

from media import check_amd64_aps, check_remote_calls
from qemu_platform import parse_cpus


class Acknowledgements(unittest.TestCase):
    def test_qemu_cpu_count(self):
        for count in range(1, 65):
            self.assertEqual(parse_cpus(str(count)), count)
        for text in ("", "0", "65", "256", "+3", "01", "-1", "3,cores=1", "三", "９", " 1", "1 "):
            with self.assertRaises(argparse.ArgumentTypeError):
                parse_cpus(text)

    def test_topologies(self):
        for count in (1, 2, 3, 4, 8, 16, 31, 32, 48, 64):
            with self.subTest(cpus=count):
                peers = count - 1
                rows = [f"root=0x3000 direct_bytes=4096 cpus={count}"]
                if peers:
                    rows += [f"GLENDA:AP index={i} apic={i * 3} root=0x3000"
                             for i in range(1, count)]
                    rows += ["GLENDA:SIPI_RETIRED",
                             f"GLENDA:CALL_REMOTE peers={peers} immediate={peers} deferred={peers}",
                             "GLENDA:SMP", f"online={count} boot_hwid=1"]
                check_amd64_aps(rows, count, "test")
                check_remote_calls(rows, count, "test")
                with self.assertRaises(RuntimeError):
                    check_amd64_aps(rows + ["GLENDA:AP index=1 apic=1 root=0x3000"], count, "test")
                with self.assertRaises(RuntimeError):
                    check_remote_calls(rows + ["GLENDA:CALL_REMOTE peers=0 immediate=0 deferred=0"],
                                       count, "test")
                if peers:
                    for bad in ("index=1 apic=1 root=0x3000", "index=1 apic=6 root=0x3000",
                                "index=2 apic=3 root=0x3000", "index=1 apic=3 root=0x5000"):
                        if peers == 1 and "apic=6 " in bad:
                            continue  # no second AP to collide with
                        with self.assertRaises(RuntimeError):
                            check_amd64_aps(rows[:1] + ["GLENDA:AP " + bad] + rows[2:], count, "test")


if __name__ == "__main__":
    unittest.main()
