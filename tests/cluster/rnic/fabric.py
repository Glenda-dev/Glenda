"""Isolated QEMU Ethernet hub and three independent Linux RXE peers."""
import argparse
import contextlib
import json
import mmap
from pathlib import Path
import re
import socket
import struct
import subprocess
import time

HERE = Path(__file__).resolve().parent
SIZE = 2 << 20


class Fabric:
    def __init__(self, output):
        self.output = Path(output).resolve()
        self.vms = {}
        self.regions = {}
        self.hub = None

    def __enter__(self):
        try:
            self.start()
            return self
        except BaseException:
            self.close()
            raise

    def start(self):
        pairs = [socket.socketpair() for _ in range(3)]
        command = ["qemu-system-x86_64", "-nodefaults", "-machine", "none", "-display", "none"]
        for i, (a, b) in enumerate(pairs):
            command.extend(["-netdev", f"socket,id=s{i},fd={a.fileno()}",
                            "-netdev", f"hubport,id=p{i},hubid=0,netdev=s{i}"])
        self.hub = subprocess.Popen(command, pass_fds=[a.fileno() for a, _ in pairs],
                                    stderr=(self.output/"hub.log").open("xb"))
        for n, (a, b) in enumerate(pairs, 1):
            a.close()
            self.vms[n] = subprocess.Popen(
                ["bash", str(HERE/"run.sh"), str(self.output), str(n), str(b.fileno())],
                pass_fds=[b.fileno()], stdin=subprocess.PIPE, stderr=subprocess.STDOUT,
                stdout=(self.output/f"node{n}.log").open("xb"))
            b.close()
        deadline = time.monotonic()+60
        for n in self.vms:
            line = self.wait(n, rf"RNIC {n} offset=(\d+) bytes=2097152", deadline)
            offset = int(line.group(1))
            if not 0 < offset <= (512 << 20)-SIZE or offset % SIZE:
                raise RuntimeError("invalid locked page")
            path = self.output/f"node{n}.ram"
            with path.open("r+b") as f:
                with mmap.mmap(f.fileno(), SIZE, offset=offset) as m:
                    if struct.unpack_from("<3Q", m) != (0x3143494e52, n, SIZE):
                        raise RuntimeError("RAM offset mismatch")
            self.regions[n] = dict(path=str(path), offset=offset, size=SIZE, pid=self.vms[n].pid)
        tmp = self.output/"windows.tmp"
        tmp.write_text(json.dumps(self.regions, indent=2)+"\n")
        tmp.replace(self.output/"windows.json")

    def log(self, n):
        return (self.output/f"node{n}.log").read_text(errors="replace")

    def wait(self, n, regex, deadline, start=0):
        while time.monotonic()<deadline:
            if self.hub.poll() is not None or self.vms[n].poll() is not None:
                raise RuntimeError(f"QEMU exited, inspect {self.output}")
            match = re.search(regex, self.log(n)[start:])
            if match:
                return match
            time.sleep(0.05)
        raise TimeoutError((n, regex, self.log(n)[-1000:]))

    def command(self, n, command):
        start = len(self.log(n))
        self.vms[n].stdin.write(command.encode()+b"\n")
        self.vms[n].stdin.flush()
        return start

    def link(self, n, up):
        action = "up" if up else "down"
        self.wait(n, f"LINK {n} {action}", time.monotonic()+10, self.command(n, action))

    def stats(self, n):
        start = self.command(n, "stats")
        self.wait(n, f"STATS {n} rx_bytes ", time.monotonic()+10, start)
        return {k:int(v) for k, v in re.findall(rf"STATS {n} (\w+) (\d+)", self.log(n)[start:])}

    @staticmethod
    def _reap(p):
        if p.poll() is None:
            p.terminate()
        try:
            p.wait(timeout=10)
        except subprocess.TimeoutExpired:
            p.kill()
            p.wait()
            raise
        finally:
            if p.stdin:
                p.stdin.close()

    def stop(self, n):
        self._reap(self.vms.pop(n))

    def close(self):
        with contextlib.ExitStack() as cleanup:
            if self.hub:
                cleanup.callback(self._reap, self.hub)
                self.hub = None
            for n in list(self.vms):
                cleanup.callback(self.stop, n)

    def __exit__(self, *exc):
        self.close()


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("output")
    args = parser.parse_args()
    with Fabric(args.output) as f:
        print(f.output/"windows.json", flush=True)
        while all(p.poll() is None for p in f.vms.values()):
            time.sleep(0.5)
