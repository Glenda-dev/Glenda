import unittest

import evidence


def fixture(profile, evacuated=True):
    names = ["start"] + (["active"] if profile else [])
    if evacuated:
        names.append("before-stop")
    names.append("final")
    phases = {name: {} for name in names}
    data = dict(app=dict(id="f"*32, size=evidence.APP, participants=[1, 2]), nodes={},
                host=dict(system="Linux"), initrd="e"*64, phases=phases, source_adapter_stopped=evacuated)
    data[evidence.LINUX] = "d"*64
    serials = {}
    for node in evidence.NODES:
        data["nodes"][node] = dict(id=node*32, offset=0, bytes=evidence.NIC)
        serial = f"Linux (none) 6.18\nlink rxe{node}/1 state ACTIVE physical_state LINK_UP netdev nic{node}\n"
        serial += f"10.87.1.0/24 src 10.87.1.{node}\nRNIC {node} offset=0 bytes={evidence.NIC}\n"
        for i, name in enumerate(names):
            if evacuated and name == "final" and node == "1":
                continue
            n = i * profile
            eth = dict.fromkeys(evidence.ETHERNET, i + 1)
            lanes = {f"{p}.{lane}": dict(send=n, recv=n, read=n*lane, write=n*lane)
                     for p in evidence.NODES if p != node for lane in (0, 1)}
            phases[name][node] = dict(lanes=lanes, ethernet=eth)
            serial += "".join(f"STATS {node} {k} {v}\r\n" for k, v in eth.items())
        serials[node] = serial.encode()
    return data, serials


class TransportTest(unittest.TestCase):
    def test_profiles_do_not_substitute(self):
        for profile in (0, 1):
            for stop in (True, False):
                data, serials = fixture(profile, stop)
                row = evidence.check_fabric(data, serials, profile, stop)
                self.assertEqual(bool(row["totals"]["2"]["cq"]["send"]), bool(profile))
                with self.assertRaises(ValueError):
                    evidence.check_fabric(data, serials, 1 - profile, stop)
                with self.assertRaises(ValueError):
                    evidence.check_fabric(data, serials, profile, not stop)

    def test_no_cross_lane_credit(self):
        data, serials = fixture(1)
        data["phases"]["active"]["2"]["lanes"]["1.1"]["read"] = 0
        with self.assertRaisesRegex(ValueError, "WRITE/READ"):
            evidence.check_fabric(data, serials, 1, True)
        data, serials = fixture(0)
        data["phases"]["before-stop"]["1"]["lanes"]["2.0"]["send"] = 1
        with self.assertRaisesRegex(ValueError, "unexpected RC"):
            evidence.check_fabric(data, serials, 0, True)

    def test_independent_backing(self):
        data, serials = fixture(1)
        data["nodes"]["3"]["id"] = data["app"]["id"]
        with self.assertRaisesRegex(ValueError, "aliased"):
            evidence.check_fabric(data, serials, 1, True)

    def test_reject_stale_statistics_and_live_source(self):
        data, serials = fixture(1)
        serials["3"] = serials["3"].replace(b"rx_bytes 3", b"rx_bytes 2")
        with self.assertRaisesRegex(ValueError, "log mismatch"):
            evidence.check_fabric(data, serials, 1, True)
        data["phases"]["final"]["1"] = data["phases"]["before-stop"]["1"]
        with self.assertRaisesRegex(ValueError, "live adapters"):
            evidence.check_fabric(data, serials, 1, True)

    def test_no_development_image(self):
        log = b"/ release / x86_64 from config\n4 ISA(s), kernel FatELF SHA-256 " + b"1"*64 + b"\n"
        self.assertEqual(evidence.check_build(log, "x86_64"), "1"*64)
        for bad in (log.replace(b"4 ISA", b"1 ISA"), log.replace(b"release", b"debug"), log*2):
            with self.assertRaises(ValueError):
                evidence.check_build(bad, "x86_64")


if __name__ == "__main__":
    unittest.main()
