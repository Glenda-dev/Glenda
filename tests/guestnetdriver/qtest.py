#!/usr/bin/env python3
"""Exercise both virtio-mmio models with a local socket Ethernet peer."""
import ctypes as c
import mmap
from pathlib import Path
import socket
import struct
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
MAC = bytes.fromhex("525400123456")
READ = c.CFUNCTYPE(c.c_uint32, c.c_uint)
WRITE = c.CFUNCTYPE(None, c.c_uint, c.c_uint32)


class Registers(c.Structure):
    _fields_ = [("read32", READ), ("write32", WRITE)]


def exercise(arch, work, invoke):
    arm = arch == "aarch64"
    ram = 0x40000000 if arm else 0x80000000
    mmio = 0x0a000200 if arm else 0x10002000
    memory = work / f"{arch}.ram"
    path = work / f"{arch}.sock"
    peer, backend = socket.socketpair()
    peer.settimeout(3)
    size = 128 << 20
    with memory.open("w+b") as f:
        f.truncate(size)
        mem = mmap.mmap(f.fileno(), size)
    # Keep the VM running so the backend delivers frames. The only instruction
    # on the emulated CPU branches to itself, leaving MMIO to qtest.
    command = [
        "qemu-system-" + arch, "-nodefaults", "-display", "none",
        "-machine", "virt,memory-backend=ram", "-accel", "tcg",
        "-cpu", "cortex-a57" if arm else "rv64", *([] if arm else ["-bios", "none"]),
        "-object", f"memory-backend-file,id=ram,size={size},mem-path={memory},share=on",
        "-m", "128M", "-global", "virtio-mmio.force-legacy=false",
        "-device", f"loader,addr={ram + (4 << 20)},data={0x14000000 if arm else 0x6f},data-len=4,cpu-num=0",
        "-netdev", f"socket,id=n0,fd={backend.fileno()}",
        "-device", "virtio-net-device,bus=virtio-mmio-bus.1,netdev=n0,mac=52:54:00:12:34:56,host_mtu=1400",
        "-qtest", f"unix:{path},server=on,wait=off", "-qtest-log", "/dev/null",
    ]
    process = subprocess.Popen(command, pass_fds=(backend.fileno(),))
    backend.close()
    q = socket.socket(socket.AF_UNIX)
    q.settimeout(3)
    try:
        deadline = time.monotonic() + 5
        while time.monotonic() < deadline and process.poll() is None:
            try:
                q.connect(str(path))
                break
            except (FileNotFoundError, ConnectionRefusedError):
                time.sleep(0.01)
        else:
            raise RuntimeError("qtest startup failed")
        stream = q.makefile("rwb", buffering=0)

        def ask(text):
            stream.write((text + "\n").encode())
            line = stream.readline().split()
            if not line or line[0] != b"OK":
                raise RuntimeError((text, line))
            return int(line[1], 0) if len(line) > 1 else 0

        io = Registers(READ(lambda off: ask(f"readl {mmio + off:#x}")),
                       WRITE(lambda off, val: ask(f"writel {mmio + off:#x} {val:#x}")))
        loan = c.create_string_buffer(4096)
        page = (c.c_uint64 * 512)()
        page[1] = 183 if arm else 243
        page[2:4] = c.addressof(loan), len(loan)
        offset = 16 << 20
        page[26:29] = c.addressof(c.c_ubyte.from_buffer(mem, offset)), 2 << 20, ram + offset

        def call(op, n=0):
            page[4] = n
            return invoke(c.byref(io), page, op)

        def receive(n):
            until = time.monotonic() + 3
            while time.monotonic() < until:
                got = call(2, n)
                if got != -11:
                    return got
                time.sleep(0.001)
            raise TimeoutError("RX timed out")

        assert ask(f"readl {mmio + 8:#x}") == 1
        got = call(1)
        assert got == int.from_bytes(MAC, "little"), (got, list(page[8:11]))
        assert page[8] == 1400 and page[10] == 1
        assert call(5) == 1 and call(2, 4096) == -11
        assert call(3, 4097) == -14 and call(3, 1440) == -90
        for j in range(260):
            frame = MAC + bytes.fromhex("52540010203088b5") + bytes([j & 255]) * 100
            wire = struct.pack(">I", len(frame)) + frame
            peer.sendall(wire)
            size = receive(4096)
            assert size == len(frame) and loan.raw[:size] == frame, (size, loan.raw[:16])
            assert call(3, size) == size
            echoed = peer.recv(len(wire), socket.MSG_WAITALL)
            assert echoed == wire, (len(echoed), echoed[:20])
        peer.sendall(wire)
        assert receive(10) == -90 and call(2, 4096) == -11
        assert call(4) == 0 and call(5) == -19
        assert call(1) == got and call(4) == 0
        print(arch, "260 frames each direction, queue wrap and reset passed")
    finally:
        process.terminate()
        process.wait(timeout=5)
        q.close()
        peer.close()
        mem.close()


def main():
    with tempfile.TemporaryDirectory() as temp:
        work = Path(temp)
        shared = work / "net.so"
        subprocess.run(["clang++", "-O2", "-std=c++20", "-Wall", "-Wextra", "-Werror",
                        "-fno-exceptions", "-shared", "-fPIC", "-Ilibs", "-Idrivers/net/virtio-net",
                        "tests/guestnetdriver/adapter.cpp", "-o", shared], check=True, cwd=ROOT)
        invoke = c.CDLL(str(shared)).invoke
        invoke.argtypes = [c.POINTER(Registers), c.POINTER(c.c_uint64), c.c_uint64]
        invoke.restype = c.c_int64
        for arch in ("aarch64", "riscv64"):
            exercise(arch, work, invoke)


if __name__ == "__main__":
    main()
