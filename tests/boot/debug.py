"""Verify a paused UEFI reset and a hardware breakpoint at the ELF entry."""

from pathlib import Path
import os
import re
import signal
import socket
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[2]


def probe(arch):
    preset = f"{arch}-uefi"
    out = ROOT / "target/reports" / f"glenda-{preset}" / "debug" / arch
    out.mkdir(exist_ok=True, parents=True)
    server = out / "debug.log"
    with server.open("w") as log:
        proc = subprocess.Popen(
            ["cargo", "xtask", "--offline", "debug", "--config", preset],
            cwd=ROOT, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT,
            start_new_session=True)
        try:
            start = time.monotonic()
            while True:
                data = server.read_text(errors="replace")
                match = re.search(
                    r"QEMU stopped at firmware reset\n([^\n]+)\n"
                    r"\(gdb\) target remote (127\.0\.0\.1:\d+)\n\(gdb\) set schedule-multiple on\n"
                    r"\(gdb\) hbreak \*(0x[0-9a-f]+)", data)
                if match:
                    break
                if proc.poll() is not None or time.monotonic() - start > 150:
                    raise RuntimeError(f"no paused target, see {server}")
                time.sleep(0.1)

            elf, address, entry = match.groups()
            gdb = subprocess.run(
                ["gdb", "-nx", "-batch", "-q", elf, "-ex", "set pagination off", "-ex", "set schedule-multiple on",
                 "-ex", f"target remote {address}", "-ex", "info registers pc",
                 "-ex", f"hbreak *{entry}", "-ex", "continue",
                 "-ex", 'printf "ENTRY_PC=%#lx\\n", $pc', "-ex", "detach"],
                cwd=ROOT, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                timeout=65)
            (out / "gdb.log").write_text(gdb.stdout)
            if gdb.returncode or f"ENTRY_PC={entry}" not in gdb.stdout:
                raise RuntimeError(f"breakpoint failed, see {out / 'gdb.log'}")
            if proc.wait(timeout=35) or "GLENDA:PASS" not in server.read_text(errors="replace"):
                raise RuntimeError(f"guest did not finish, see {server}")
            with socket.socket() as check:
                if check.connect_ex(("127.0.0.1", int(address.split(":")[1]))) == 0:
                    raise RuntimeError("debug listener still open")
            print(f"{arch} stopped at {entry}, detached, booted and closed {address}")
        finally:
            if proc.poll() is None:
                os.killpg(proc.pid, signal.SIGINT)
                try:
                    proc.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    os.killpg(proc.pid, signal.SIGKILL)
                    proc.wait()


if __name__ == "__main__":
    for target in sys.argv[1:] or ("riscv64", "aarch64"):
        probe(target)
