"""Synthetic BusyBox, iproute2 and musl dumps. Never change host networking."""
import unittest

import rtnetlink as rt


MUSL = """musl 1 lo mtu 65536 mac 00:00:00:00:00:00
musl 2 eth0 mtu 1500 mac 52:54:00:12:34:56
RTM_NEWROUTE rejected
"""
ADDR = """1: lo: <LOOPBACK,UP,LOWER_UP> mtu 65536 state UNKNOWN
    link/loopback 00:00:00:00:00:00 brd 00:00:00:00:00:00
    inet 127.0.0.1/8 scope host lo
2: eth0: <BROADCAST,MULTICAST,UP> mtu 1500 state UP
    link/ether 52:54:00:12:34:56 brd ff:ff:ff:ff:ff:ff
    inet 10.0.2.15/24 brd 10.0.2.255 scope global eth0
"""
HEADER = "Iface Destination Gateway Flags RefCnt Use Metric Mask MTU Window IRTT\n"
DEFAULT = "eth0 00000000 0202000A 0003 0 0 0 00000000 0 0 0\n"
CONNECTED = "eth0 0002000A 00000000 0001 0 0 0 00FFFFFF 0 0 0\n"
ROUTE = "10.0.2.0/24 dev eth0 proto kernel scope link src 10.0.2.15\n"
GATEWAY = "default via 10.0.2.2 dev eth0\n"


class RtnetlinkTests(unittest.TestCase):
    def test_link_and_address(self):
        ref = rt.interfaces(MUSL)
        rt.check_links(ADDR, ref, True)
        link = "\n".join(line for line in ADDR.splitlines() if "inet " not in line)
        rt.check_links(link, ref, False)
        for old, new in (("1500", "1492"), ("1: lo", "2: lo"), ("52:54", "51:54"),
                         ("10.0.2.15/24", "10.0.2.16/24"), ("127.0.0.1/8", "127.0.0.1/32")):
            with self.subTest(old=old), self.assertRaises(RuntimeError):
                rt.check_links(ADDR.replace(old, new), ref, True)
        with self.assertRaises(RuntimeError):
            rt.interfaces(MUSL.replace("rejected", "accepted"))

    def test_route_changes(self):
        both = rt.routes(HEADER + DEFAULT + CONNECTED, True)
        local = rt.routes(HEADER + CONNECTED, False)
        rt.check_routes(GATEWAY + ROUTE, both)
        rt.check_routes(ROUTE, local)
        with self.assertRaises(RuntimeError):
            rt.routes(HEADER + DEFAULT + CONNECTED, False)
        with self.assertRaises(RuntimeError):
            rt.check_routes(GATEWAY + ROUTE, local)
        for bad in (GATEWAY.replace(".2.2", ".2.3") + ROUTE, ROUTE + GATEWAY*2,
                    GATEWAY + ROUTE.replace("eth0", "lo"), GATEWAY + ROUTE.replace(".15", ".17")):
            with self.assertRaises(RuntimeError):
                rt.check_routes(bad, both)

    def test_neighbor_presence(self):
        header = "IP address HW type Flags HW address Mask Device\n"
        arp = "10.0.2.2 0x1 0x2 52:55:0a:00:02:02 * eth0\n"
        output = "10.0.2.2 dev eth0 lladdr 52:55:0a:00:02:02 REACHABLE\n"
        rt.check_neighbors("", rt.neighbors(header))
        rt.check_neighbors(output, rt.neighbors(header + arp))
        for invalid in ("", output + output, output.replace("52:55", "52:54")):
            with self.assertRaises(RuntimeError):
                rt.check_neighbors(invalid, rt.neighbors(header + arp))


if __name__ == "__main__":
    unittest.main()
