"""Observe the ELF entry and frozen native ABI registers from outside the guest."""

from pathlib import Path
import os
import re
import signal
import socket
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[2]


def breakpoints(arch, entry):
    result = {
        "riscv64": "$a0, $a1, $a2",
        "aarch64": "$x0, $x1, $x2",
        "x86_64": "$rax, $rdx, $r8",
    }[arch]
    commands = [
        "set confirm off", "set language c", "info registers pc",
        f"hbreak *{entry}", "continue", 'printf "ENTRY_PC=%#lx\\n", $pc',
        "delete breakpoints",
    ]
    markers = [f"ENTRY_PC={entry}"]
    # Observe the first BootGet before the gateway enters the private dispatcher.
    target, args, alignment = {
        "riscv64": ("$t0", "$a7, $a0, $a1, $a2, $a3, $a4, $a5", 0),
        "aarch64": ("$x16", "$x8, $x0, $x1, $x2, $x3, $x4, $x5", 0),
        "x86_64": ("$r11", "$rax, $rdi, $rsi, $rdx, $r10, $r8, $r9", 8),
    }[arch]
    commands += [
        "hbreak *glenda_invoke", "continue",
        'printf "NATIVE_GATE=%d,%ld,%#lx,%ld,%#lx,%ld,%ld,%ld,%ld\\n", '
        f'{target} == $pc, ((unsigned long)$sp & 15), {args}',
        "delete breakpoints",
    ]
    markers.append(f"NATIVE_GATE=1,{alignment},0x474c0001,5,0x401,0,10,0,0")
    extra = {
        "riscv64": "$a3, $a4, $a5",
        "aarch64": "$x3, $x4, $x5",
        "x86_64": "$rdi, $rsi, $r10",
    }[arch]
    # The user text is remapped at 0x10000. Break before any instruction
    # in the fixture could adapt the raw return values to its own ABI.
    commands += [
        "set $query = 0x10000 + ((unsigned long)&glenda_user_query_return "
        "- (unsigned long)&glenda_user_fixture)",
        "hbreak *$query", "continue",
        f'printf "NATIVE_QUERY=%d,%ld,%ld,%ld\\n", $pc == $query, {result}',
        "delete breakpoints",
        "set $accept = 0x10000 + ((unsigned long)&glenda_user_short_return "
        "- (unsigned long)&glenda_user_fixture)",
        "hbreak *$accept", "continue",
        'printf "NATIVE_SHORT=%d,%ld,%ld,%ld,%ld,%ld,%ld\\n", '
        f'$pc == $accept, {result}, {extra}',
        "delete breakpoints", "detach",
    ]
    markers.append("NATIVE_QUERY=1,0,2,1")
    markers.append("NATIVE_SHORT=1,0,9,4,3,10,20")
    return [arg for command in commands for arg in ("-ex", command)], markers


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
            commands, markers = breakpoints(arch, entry)
            transcript = out / "gdb.log"
            # Retain partial progress even if firmware never reaches the ELF.
            with transcript.open("w") as output:
                gdb = subprocess.run(
                    ["gdb", "-nx", "-batch", "-q", elf, "-ex", "set pagination off",
                     "-ex", "set schedule-multiple on", "-ex", f"target remote {address}", *commands],
                    cwd=ROOT, stdout=output, stderr=subprocess.STDOUT, timeout=120)
            observed = transcript.read_text(errors="replace").splitlines()
            if gdb.returncode or any(observed.count(m) != 1 for m in markers):
                raise RuntimeError(f"breakpoint failed, see {transcript}")
            if proc.wait(timeout=35) or "GLENDA:PASS" not in server.read_text(errors="replace"):
                raise RuntimeError(f"guest did not finish, see {server}")
            with socket.socket() as check:
                if check.connect_ex(("127.0.0.1", int(address.split(":")[1]))) == 0:
                    raise RuntimeError("debug listener still open")
            print(f"{arch} stopped at {entry}, verified native ABI, detached, booted and closed {address}")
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
