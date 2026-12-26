"""An isolated Ethernet link between a QEMU guest and its own Slirp backend."""

import ipaddress
import json
from pathlib import Path
import select
import socket
import struct
import threading
import time


def syn(frame):
    if len(frame) < 54 or frame[12:14] != b'\x08\x00' or frame[23] != 6:
        return None
    start = 14 + 4 * (frame[14] & 15)
    if len(frame) < start + 20 or frame[start + 13] & 0x12 != 2:
        return None
    sport, dport, seq = struct.unpack_from("!HHI", frame, start)
    if dport != 443:
        return None
    return dict(ip=str(ipaddress.IPv4Address(frame[30:34])), source=sport, port=dport, seq=seq)


class Link:
    """No host tap, route, proxy or DNS changes. Forward all but selected SYNs."""

    def __init__(self, directory: Path, arch=None):
        self.guest, self.nic = socket.socketpair()
        self.nat, self.user = socket.socketpair()
        self.guest.settimeout(5)
        self.nat.settimeout(5)
        self.directory = directory
        self.fds = (self.nic.fileno(), self.user.fileno())
        device = ("virtio-net-pci,addr=0x5,disable-legacy=on,romfile=" if arch in ("x86_64", "loongarch64") else
                  "virtio-net-device,bus=virtio-mmio-bus.1")
        self.args = [
            "-netdev", f"socket,id=wire,fd={self.fds[0]}",
            "-device", device + ",netdev=wire,mac=52:54:00:12:34:56",
            "-netdev", f"socket,id=relay,fd={self.fds[1]}",
            "-netdev", "user,id=nat",
            "-netdev", "hubport,id=uplink,hubid=0,netdev=relay",
            "-netdev", "hubport,id=slirp,hubid=0,netdev=nat",
            "-object", f"filter-dump,id=capture,netdev=wire,file={directory}/guest.pcap",
            "-object", f"filter-dump,id=outside,netdev=nat,file={directory}/nat.pcap",
        ]
        self.worker = threading.Thread(target=self.forward, daemon=True)
        self.fail = None

    def start(self):
        self.nic.close()
        self.user.close()
        self.worker.start()

    def finish(self):
        self.worker.join(timeout=6)
        self.guest.close()
        self.nat.close()
        if self.worker.is_alive() or self.fail:
            raise RuntimeError("Ethernet relay failed") from self.fail

    def forward(self):
        first = True
        buffers = {self.guest: bytearray(), self.nat: bytearray()}
        try:
            with ((self.directory / "loss.jsonl").open("x") as log,
                  (self.directory / "syn.jsonl").open("x") as syns):
                while True:
                    for src in select.select(list(buffers), [], [])[0]:
                        data = src.recv(65536)
                        if not data:
                            return
                        buf = buffers[src]
                        buf.extend(data)
                        while len(buf) >= 4:
                            size, = struct.unpack_from("!I", buf)
                            if not 14 <= size <= 65535:
                                raise ValueError("invalid Ethernet frame")
                            if len(buf) < 4 + size:
                                break
                            wire = bytes(buf[:4 + size])
                            del buf[:4 + size]
                            event = syn(wire[4:]) if src is self.guest else None
                            if event:
                                event["monotonic_ns"] = time.monotonic_ns()
                                print(json.dumps(event), file=syns, flush=True)
                            if event and (event["source"] == 48001 or first):
                                if event["source"] != 48001:
                                    first = False
                                print(json.dumps(event), file=log, flush=True)
                                continue
                            dst = self.nat if src is self.guest else self.guest
                            dst.sendall(wire)
        except Exception as error:
            self.fail = error
