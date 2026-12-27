"""Reject stale or fabricated AP acknowledgements in Q35 diagnostic logs."""

import unittest

from media import check_amd64_aps, check_remote_calls


class Acknowledgements(unittest.TestCase):
    def test_topologies(self):
        for count in (1, 2, 4, 8):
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
