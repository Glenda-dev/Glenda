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


def native_roots(arch, lines, no_asid=False):
    if no_asid and arch != "riscv64":
        raise ValueError("only RV64 has the ASIDLEN fallback")
    records = [line for line in lines if line.startswith("NATIVE_ROOTS=")]
    if len(records) != 1:
        raise RuntimeError("expected two user translation registers")
    match = re.fullmatch(r"NATIVE_ROOTS=(0x[0-9a-f]+),(0x[0-9a-f]+)", records[0])
    if not match:
        raise RuntimeError("missing user translation register")
    values = tuple(int(raw, 16) for raw in match.groups())
    if arch == "aarch64":
        if tuple(r >> 48 for r in values) != (2, 3):
            raise RuntimeError("wrong TTBR0 ASIDs")
        roots = [r & ((1 << 48) - 1) for r in values]
    elif arch == "riscv64":
        ids = tuple((r >> 44) & 0xffff for r in values)
        if any(r >> 60 != 8 for r in values) or ids not in ((2, 3), (0, 0)):
            raise RuntimeError("wrong Sv39 mode or ASIDs")
        if no_asid and ids != (0, 0):
            raise RuntimeError("ASID fallback did not stay on ASID 0")
        roots = [(r & ((1 << 44) - 1)) << 12 for r in values]
    elif arch == "x86_64":
        roots = values
    else:
        raise RuntimeError("unknown native platform")
    if roots[0] == roots[1] or any(r == 0 or r % 4096 for r in roots):
        raise RuntimeError("user roots must be aligned and distinct")
    return [hex(r) for r in values]


def native_transcript(arch, lines, entry, no_asid=False):
    """Check both value and order, including unexpected or duplicate markers."""
    _, markers = breakpoints(arch, entry, no_asid)
    observed = [line for line in lines if line.startswith(("ENTRY_PC=", "NATIVE_"))]
    if observed[:-1] != markers or not observed[-1].startswith("NATIVE_ROOTS="):
        raise RuntimeError("unexpected native ABI breakpoint sequence")
    return native_roots(arch, observed, no_asid)


def breakpoints(arch, entry, no_asid=False):
    space = {"riscv64": "$satp", "aarch64": "$TTBR0_EL1", "x86_64": "$cr3"}[arch]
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
    if no_asid:
        if arch != "riscv64":
            raise ValueError("only RV64 has the ASIDLEN fallback")
        # Simulate WARL truncation of the first ASID on a separate boot.
        # Change only a0 before the satp write and the initial full fence.
        commands += [
            "hbreak *glenda_enter_user", "continue",
            'printf "NATIVE_TAG_INPUT=%lu\\n", (((unsigned long)$a0 >> 44) & 0xffff)',
            "set $a0 = ((unsigned long)$a0 & 0xf0000fffffffffff)",
            "delete breakpoints",
        ]
        markers.append("NATIVE_TAG_INPUT=2")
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
        f"set $sender_root = (unsigned long){space}",
        "delete breakpoints",
        "set $accept = 0x10000 + ((unsigned long)&glenda_user_short_return "
        "- (unsigned long)&glenda_user_fixture)",
        "hbreak *$accept", "continue",
        'printf "NATIVE_SHORT=%d,%ld,%ld,%ld,%ld,%ld,%ld\\n", '
        f'$pc == $accept, {result}, {extra}',
        f'printf "NATIVE_ROOTS=%#lx,%#lx\\n", $sender_root, (unsigned long){space}',
        "delete breakpoints", "detach",
    ]
    markers.append("NATIVE_QUERY=1,0,2,1")
    markers.append("NATIVE_SHORT=1,0,9,4,3,10,20")
    return [arg for command in commands for arg in ("-ex", command)], markers


def probe(arch, no_asid=False):
    preset = f"{arch}-uefi"
    out = ROOT / "target/reports" / f"glenda-{preset}" / "debug" / arch
    if no_asid:
        out = out / "asid-fallback"
    out.mkdir(exist_ok=True, parents=True)
    server = out / "debug.log"
    with server.open("w") as log:
        # Leave the ordinary four-hart probe intact. The additional fault
        # injection exercises only the local, immutable address-space pair.
        options = ["--uniprocessor"] if no_asid else []
        proc = subprocess.Popen(
            ["cargo", "xtask", "--offline", "debug", "--config", preset, *options],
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
            commands, _ = breakpoints(arch, entry, no_asid)
            transcript = out / "gdb.log"
            # Retain partial progress even if firmware never reaches the ELF.
            with transcript.open("w") as output:
                gdb = subprocess.run(
                    ["gdb", "-nx", "-batch", "-q", elf, "-ex", "set pagination off",
                     "-ex", "set schedule-multiple on", "-ex", f"target remote {address}", *commands],
                    cwd=ROOT, stdout=output, stderr=subprocess.STDOUT, timeout=120)
            observed = transcript.read_text(errors="replace").splitlines()
            if gdb.returncode:
                raise RuntimeError(f"breakpoint failed, see {transcript}")
            native_transcript(arch, observed, entry, no_asid)
            status = proc.wait(timeout=35)
            console = server.read_text(errors="replace")
            if status or "GLENDA:PASS" not in console:
                raise RuntimeError(f"guest did not finish, see {server}")
            if no_asid and re.findall(r"^root=0x[0-9a-f]+ direct_bytes=\d+ cpus=(\d+)$",
                                      console, re.MULTILINE) != ["1"]:
                raise RuntimeError("ASID fallback did not execute on exactly one hart")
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
        if target == "riscv64":
            probe(target, no_asid=True)
