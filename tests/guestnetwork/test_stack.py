"""Run the embedded stack with Ethernet frames carried by a QEMU user hub."""

import ctypes as c
import mmap
from pathlib import Path
import secrets
import select
import socket
import struct
import subprocess
import time

ROOT = Path(__file__).resolve().parents[2]
TARGET = ROOT / "target/testnet/host"


def exercise():
    subprocess.run(["cargo", "rustc", "--frozen", "--manifest-path",
                    "services/network/network/Cargo.toml", "--target-dir", TARGET,
                    "--crate-type", "cdylib"], cwd=ROOT, check=True)
    lib = c.CDLL(str(TARGET / "debug/libglenda_ip.so"))
    ip = lib.glenda_ip
    ip.argtypes = [c.c_uint64] * 7
    ip.restype = c.c_int64
    memory = mmap.mmap(-1, 8 << 20)
    loan = c.create_string_buffer(65536)

    def call(op, a=0, b=0, x=0, y=0):
        return ip(op, a, b, x, y, c.addressof(loan), len(loan))

    assert call(100, 0x563412005452, secrets.randbits(64),
                c.addressof(c.c_ubyte.from_buffer(memory)), len(memory)) == 0
    assert call(14, 19) == 0x10049
    loop = (0x7f000001 << 16) | 5000
    dns = (0x0a000203 << 16) | 53
    server, client = call(1, 1), call(1, 1)
    assert call(3, server, loop) == call(11, server, 4) == 0
    assert call(4, client, loop) == -115
    for _ in range(8):
        call(102, time.monotonic_ns())
    assert call(7, server, 1) == 1
    child = call(12, server)
    assert child > 0
    assert call(16, child, 1, 1) == 0 and call(17, child, 1) == 1
    assert call(6, client, 8) == -11
    loan.value = b"stream"
    assert call(5, child, 6) == 6
    call(102, time.monotonic_ns())
    assert call(6, client, 3, 2) == 3 and loan.raw[:3] == b"str"
    assert call(6, client, 8) == 6 and loan.raw[:6] == b"stream"
    assert call(10, child, 1) == 0
    call(102, time.monotonic_ns())
    assert call(6, client, 8) == 0
    assert call(103) == 0 and call(14, 11) > 0
    assert call(14, 14) == 144
    snapshot = struct.unpack_from("<18Q", loan.raw)
    assert snapshot[:13] == tuple(call(14, key) for key in range(1, 14))
    assert snapshot[13:15] == (0, 0) and snapshot[15] > 0
    for handle in [child, client, server]:
        assert call(2, handle) == 0 and call(2, handle) == -9
    udp, other = call(1, 2), call(1, 2)
    assert call(3, udp, loop) == 0 and call(3, other, loop) == -98
    loan.value = b"udp"
    assert call(5, other, 3, loop) == 3
    call(102, time.monotonic_ns())
    assert call(6, udp, 1, 34) == 3
    assert call(6, udp, 8) == 3 and loan.raw[:3] == b"udp"
    assert call(15, 0x0a00020f, 24, 0, 0x0a000203) == 0
    assert call(14, 19) == 0x10049
    assert call(5, other, 3, (0x01010101 << 16) | 53) == -101
    assert call(15, 0x0a00020f, 24, 0x0a000202, 0x0a000203) == 0
    print("Loopback ARP/TCP/UDP, MSG_PEEK, half-close, route removal passed", flush=True)

    peer, backend = socket.socketpair()
    peer.settimeout(2)
    cmd = ["qemu-system-aarch64", "-machine", "virt", "-cpu", "cortex-a57",
           "-nodefaults", "-display", "none", "-netdev", "user,id=nat",
           "-netdev", f"socket,id=wire,fd={backend.fileno()}",
           "-netdev", "hubport,id=p0,hubid=0,netdev=nat",
           "-netdev", "hubport,id=p1,hubid=0,netdev=wire"]
    qemu = subprocess.Popen(cmd, pass_fds=(backend.fileno(),))
    backend.close()
    try:
        received = sent = 0

        def step():
            nonlocal received, sent
            while select.select([peer], [], [], 0.001)[0]:
                size, = struct.unpack(">I", peer.recv(4, socket.MSG_WAITALL))
                assert size <= len(loan)
                loan.raw = peer.recv(size, socket.MSG_WAITALL)
                assert call(101, size) == 0
                received += size
            call(102, time.monotonic_ns())
            while (size := call(103)):
                assert size > 0
                peer.sendall(struct.pack(">I", size) + loan.raw[:size])
                call(104)
                sent += size

        query = bytes.fromhex("133701000001000000000000096c6f63616c686f73740000010001")
        loan.raw = query
        assert call(5, other, len(query), dns) == len(query)
        deadline = time.monotonic() + 6
        while time.monotonic() < deadline and not call(7, other, 1):
            step()
        n = call(6, other, 4096)
        assert n >= 12 and loan.raw[:2] == query[:2] and loan.raw[2] & 128, n
        assert call(14, 8) == 0x0a000203 and call(14, 13)
        assert call(14, 14) == 144
        assert struct.unpack_from("<2Q", loan.raw, 13 * 8) == (received, sent)
        print("QEMU user network ARP and UDP DNS response passed")
    finally:
        qemu.terminate()
        qemu.wait(timeout=5)
        peer.close()


if __name__ == "__main__":
    exercise()
