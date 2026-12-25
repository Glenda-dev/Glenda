"""Correlate QEMU's two Ethernet captures with the forwarding decisions."""
import ctypes as c
import ipaddress
import json
from pathlib import Path
import socket
import struct

GUEST = "10.0.2.15"
GATEWAY = "10.0.2.2"
DNS = "10.0.2.3"
HOST = "cdn.alpinelinux.org"


def require(value, reason):
    if not value:
        raise ValueError(reason)


class Header(c.Structure):
    _fields_ = [("s", c.c_long), ("us", c.c_long),
                ("caplen", c.c_uint32), ("length", c.c_uint32)]


def frames(path):
    pcap = c.CDLL("libpcap.so.1")
    pcap.pcap_open_offline.argtypes = [c.c_char_p, c.c_char_p]
    pcap.pcap_open_offline.restype = c.c_void_p
    pcap.pcap_datalink.argtypes = [c.c_void_p]
    pcap.pcap_close.argtypes = [c.c_void_p]
    head, data = c.POINTER(Header)(), c.c_void_p()
    pcap.pcap_next_ex.argtypes = [c.c_void_p, c.POINTER(type(head)), c.POINTER(type(data))]
    buf = c.create_string_buffer(256)
    handle = pcap.pcap_open_offline(bytes(path), buf)
    require(handle, buf.value)
    try:
        require(pcap.pcap_datalink(handle) == 1, "expected DLT_EN10MB")
        while True:
            status = pcap.pcap_next_ex(handle, c.byref(head), c.byref(data))
            if status == -2:
                return
            require(status == 1, "pcap read")
            h = head.contents
            require(14 <= h.caplen == h.length <= 65535, "truncated Ethernet")
            yield h.s * 1000000 + h.us, c.string_at(data, h.caplen)
    finally:
        pcap.pcap_close(handle)


def number(data, offset):
    return struct.unpack_from("!H", data, offset)[0]


def resolve(packet, port, pending, answers, stamp):
    # glibc's resolver validates compression pointers, bounds and name length.
    expand = c.CDLL(None).dn_expand
    expand.argtypes = [c.c_void_p, c.c_void_p, c.c_void_p, c.c_char_p, c.c_int]
    storage = c.create_string_buffer(packet)
    addr = c.addressof(storage)

    def name(at):
        require(at < len(packet), "DNS name offset")
        out = c.create_string_buffer(1025)
        used = expand(addr, addr + len(packet), addr + at, out, len(out))
        require(used > 0, "invalid DNS name")
        return out.value.decode("ascii").lower(), at + used

    msg, flags, qd, an = struct.unpack_from("!4H", packet)
    if qd != 1:
        return
    host, cursor = name(12)
    if host != HOST or packet[cursor:cursor + 4] != b"\x00\x01\x00\x01":
        return
    cursor += 4
    key = port, msg
    if not flags & 0x8000:
        pending[key] = stamp
        return
    if flags & 0xf or key not in pending:
        return
    owners = {host}
    peers = []
    for _ in range(an):
        owner, cursor = name(cursor)
        typ, cls, ttl, size = struct.unpack_from("!HHIH", packet, cursor)
        cursor += 10
        require(cursor + size <= len(packet), "DNS RDATA")
        if owner in owners and cls == 1:
            if typ == 5:
                owners.add(name(cursor)[0])
            elif typ == 1 and size == 4:
                peers.append(socket.inet_ntoa(packet[cursor:cursor + size]))
        cursor += size
    if peers:
        answers.append(dict(query_us=pending.pop(key), reply_us=stamp, port=port,
                            id=msg, host=host, peers=peers))


def scan(path):
    flows, pending, answers, arp = {}, {}, [], []
    for stamp, frame in frames(path):
        kind = number(frame, 12)
        pkt = frame[14:]
        if kind == 0x806 and len(pkt) >= 28:
            op = number(pkt, 6)
            src, dst = socket.inet_ntoa(pkt[14:18]), socket.inet_ntoa(pkt[24:28])
            if (op, src, dst) in ((1, GUEST, GATEWAY), (2, GATEWAY, GUEST)):
                arp.append(dict(us=stamp, op=op, src=src, dst=dst, mac=pkt[8:14].hex(":")))
        if kind != 0x800 or len(pkt) < 20 or pkt[0] >> 4 != 4:
            continue
        src, dst = socket.inet_ntoa(pkt[12:16]), socket.inet_ntoa(pkt[16:20])
        segment = pkt[4 * (pkt[0] & 15):number(pkt, 2)]
        if len(segment) < 8:
            continue
        sport, dport = struct.unpack_from("!HH", segment)
        if pkt[9] == 17 and ((src, dst, dport) == (GUEST, DNS, 53)
                             or (src, dst, sport) == (DNS, GUEST, 53)):
            resolve(segment[8:], sport if src == GUEST else dport, pending, answers, stamp)
        if pkt[9] != 6 or len(segment) < 20:
            continue
        outgoing = src == GUEST and dport == 443
        if not outgoing and not (dst == GUEST and sport == 443):
            continue
        key = (sport, dst) if outgoing else (dport, src)
        seq, ack = struct.unpack_from("!II", segment, 4)
        flags, payload = segment[13], segment[4 * (segment[12] >> 4):]
        if outgoing and flags & 0x12 == 2:
            if key not in flows:
                flows[key] = dict(source=sport, peer=dst, seq=seq, syn_us=[],
                                  tx_bytes=0, rx_bytes=0, hello={})
            require(seq == flows[key]["seq"], "ambiguous TCP port reuse")
            flows[key]["syn_us"].append(stamp)
        if key not in flows:
            continue
        flow = flows[key]
        if outgoing:
            if "server_seq" in flow and flags & 16 and ack == (flow["server_seq"] + 1) % 2**32:
                flow.setdefault("ack_us", stamp)
            offset = (seq - flow["seq"] - 1) % 2**32
            if payload and offset < 8192:
                flow["hello"][offset] = payload
            flow["tx_bytes"] += len(payload)
        else:
            if flags & 0x12 == 0x12 and ack == (flow["seq"] + 1) % 2**32:
                flow.update(synack_us=stamp, server_seq=seq)
            flow["rx_bytes"] += len(payload)
    for flow in flows.values():
        prefix = b""
        for start, data in sorted(flow.pop("hello").items()):
            if start > len(prefix):
                break
            prefix += data[len(prefix) - start:]
        host = HOST.encode()
        sni = struct.pack("!HHHBH", 0, len(host) + 5, len(host) + 3, 0, len(host)) + host
        if prefix[:2] == b"\x16\x03" and prefix[5:6] == b"\x01" and sni in prefix:
            flow["sni"] = HOST
    return flows, answers, arp


def observe(directory: Path):
    """Require the timeout, recovered connection, DNS, ARP, and TLS on both taps."""
    guest, answers, arp = scan(directory / "guest.pcap")
    nat, outside_answers, outside_arp = scan(directory / "nat.pcap")
    drops = [json.loads(line) for line in (directory / "loss.jsonl").read_text().splitlines()]
    for events in (arp, outside_arp):
        require(any(req["op"] == 1 and rep["op"] == 2 and req["us"] < rep["us"]
                    for req in events for rep in events), "missing gateway ARP exchange")
    def replies(trace):
        return [(item["id"], item["port"], item["peers"]) for item in trace]

    require(answers and replies(answers) == replies(outside_answers), "DNS A replies differ across link")
    timeout, recovered, transfers = [], [], []
    for key, flow in guest.items():
        port, ip = key
        require(port != 48000, "no-route probe reached the network")
        require(ipaddress.ip_address(ip).is_global, "non-public TLS peer")
        matches = [a for a in answers if ip in a["peers"] and a["reply_us"] <= flow["syn_us"][0]]
        require(matches, "peer absent from earlier DNS A answers")
        flow["dns_id"] = matches[-1]["id"]
        lost = [d for d in drops if (d["source"], d["ip"], d["seq"], d["port"])
                == (port, ip, flow["seq"], 443)]
        flow["dropped"] = len(lost)
        if port == 48001:
            require(key not in nat and "synack_us" not in flow
                    and len(lost) == len(flow["syn_us"]) >= 3, "timeout SYN leak")
            timeout.append(flow)
            continue
        require(key in nat, "missing NAT flow")
        outside = nat[key]
        require(outside["seq"] == flow["seq"] and
                len(outside["syn_us"]) + len(lost) == len(flow["syn_us"]), "SYN mismatch")
        for leg in (flow, outside):
            require(leg.get("sni") == HOST and leg["rx_bytes"] > 1024 and
                    leg["syn_us"][0] <= leg["synack_us"] <= leg["ack_us"], "TLS or TCP handshake")
        flow["forwarded_syn_us"] = outside["syn_us"]
        if lost:
            require(len(lost) == 1 and flow["syn_us"][1] - flow["syn_us"][0] > 100000,
                    "expected delayed SYN retransmit")
            recovered.append(flow)
        transfers.append(flow)
    require(len(timeout) == len(recovered) == 1, "missing controlled loss")
    require(sum(f["dropped"] for f in guest.values()) == len(drops), "unmatched drops")
    require(len(transfers) >= 2, "expected multiple TLS transfers")
    return dict(gateway=arp, dns=answers, timeout=timeout[0], recovered=recovered[0],
                transfers=transfers, peers=sorted({flow["peer"] for flow in transfers}))


if __name__ == "__main__":
    import sys
    print(json.dumps(observe(Path(sys.argv[1])), indent=2))
