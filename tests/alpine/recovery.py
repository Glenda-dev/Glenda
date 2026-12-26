"""Power off Glenda after the JBD2 commit flush, before checkpoint I/O."""

import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import signal
import struct
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from console import Guest, IMAGE, digest, products, require
from network.disks import prepare_layer

BLOCK = 4096
MAGIC = 0xc03b3998


def inspect(disk, sentinel=None, *, mounted=False):
    """Read the single-extent inode 8 profile emitted by the storage service."""
    with disk.open("rb") as stream:
        first = stream.read(BLOCK)

        def u32(at):
            return struct.unpack_from("<I", first, 1024 + at)[0]

        require(u32(24) == 2 and u32(224) == 8, "unexpected journal inode or block size")
        stream.seek(BLOCK + 8)
        table, = struct.unpack("<I", stream.read(4))
        stream.seek(table * BLOCK + 7 * 256 + 40)
        magic, entries, _, depth, _, logical, length, high, base = struct.unpack(
            "<HHHHIIHHI", stream.read(24))
        require((magic, entries, depth, logical, length, high) == (0xf30a, 1, 0, 0, 4096, 0),
                "unsupported journal extent")
        # Only the ext4 recovery bit and its checksum may change outside the log.
        home = hashlib.sha256(first[:1120] + struct.pack("<I", u32(96) & ~4)
                              + first[1124:2044] + first[2048:])
        for offset, end in ((BLOCK, base * BLOCK),
                            ((base + length) * BLOCK, disk.stat().st_size)):
            stream.seek(offset)
            remaining = end - offset
            while remaining > 0:
                chunk = stream.read(min(remaining, 1 << 20))
                require(chunk, "short ext4 read")
                home.update(chunk)
                remaining -= len(chunk)
        stream.seek(base * BLOCK)
        header = stream.read(BLOCK)
        hdr = struct.unpack_from(">8I", header)
        require(hdr[:2] == (MAGIC, 4) and hdr[3:6] == (BLOCK, length, 1), "journal format")
        seq, start = hdr[6:]
        state = dict(sequence=seq, start=start, needs_recovery=bool(u32(96) & 4),
                     home_sha256=home.hexdigest(), journal_block=base)
        if sentinel is None:
            require(not start and state["needs_recovery"] == mounted,
                    "wrong recovery flag or nonempty journal")
            return state
        require(start == 1 and state["needs_recovery"], "missing published journal")
        count = 0
        found = False
        while stream.tell() < (base + length) * BLOCK:
            desc = stream.read(BLOCK)
            magic, kind, sequence = struct.unpack_from(">III", desc)
            require(magic == MAGIC and sequence == seq, "JBD2 sequence mismatch")
            if kind == 2:
                require(count and found, "sentinel absent from committed journal data")
                state.update(blocks=count, commit_block=stream.tell() // BLOCK - 1)
                return state
            require(kind == 1, "expected descriptor")
            tag = 12
            while True:
                dest, flags = struct.unpack_from(">II", desc, tag)
                require(dest < u32(4) and not base <= dest < base + length and not flags & ~11,
                        "invalid journal tag")
                tag += 8
                if not flags & 2:
                    require(desc[tag:tag+16] == header[48:64], "journal UUID")
                    tag += 16
                found |= sentinel in stream.read(BLOCK)
                count += 1
                if flags & 8:
                    break
        raise RuntimeError("missing commit block")


def cut(guest, sock, elf, sentinel):
    log = guest.directory / "gdb.log"
    deadline = time.monotonic() + 15
    while not sock.is_socket():
        require(time.monotonic() < deadline and guest.proc.poll() is None, "no QEMU socket")
        time.sleep(0.02)
    seq, blocks = {"aarch64": ("x0", "x1"), "riscv64": ("a0", "a1"),
                   "loongarch64": ("a0", "a1"), "x86_64": ("rdi", "rsi")}[guest.arch]
    dbg = "loongarch64-linux-gnu-gdb" if guest.arch == "loongarch64" else "gdb"
    cmd = [dbg, "-nx", "-q", "-iex", "set auto-load off", str(elf),
           "-ex", "set language c", "-ex", "set pagination off", "-ex", "set schedule-multiple on",
           "-ex", f"target remote {sock}", "-ex", "hbreak *glenda_committed",
           "-ex", "continue", "-ex",
           'printf "CUT pc=%#lx symbol=%#lx seq=%lu blocks=%lu\\n", $pc, &glenda_committed, '
           f'${seq}, ${blocks}']
    with log.open("xb") as output, sp.Popen(cmd, stdin=sp.PIPE, stdout=output,
                                            stderr=sp.STDOUT, env={**os.environ, "DEBUGINFOD_URLS": ""}) as gdb:
        try:
            guest.expect("/ # ", timeout=120)
            guest.send(f"echo {sentinel} > /var/tmp/crash; sync")
            deadline = time.monotonic() + 60
            while True:
                data = log.read_bytes()
                match = re.search(rb"CUT pc=(0x\w+) symbol=(0x\w+) seq=(\d+) blocks=(\d+)", data)
                if match:
                    break
                require(gdb.poll() is None and time.monotonic() < deadline and guest.receive(.05),
                        f"no commit breakpoint, see {log}")
            pc, symbol, sequence, blocks = match.groups()
            require(pc == symbol and b"Breakpoint 1, glenda_committed" in data, f"wrong breakpoint, see {log}")
            guest.proc.kill()
            require(guest.proc.wait(timeout=10) == -signal.SIGKILL, "failed to cut power")
            return dict(pc=pc.decode(), sequence=int(sequence), blocks=int(blocks))
        finally:
            gdb.kill()


def check(arch, directory, image=IMAGE, offline=True):
    """Use cached fixtures only. No host writes are permitted between boots."""
    directory, image = Path(directory).absolute(), Path(image).absolute()
    require(arch in ("aarch64", "riscv64", "x86_64", "loongarch64"), "unsupported architecture")
    directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    elf = products(image, arch) / "system/kernel.elf"
    expected = json.loads((image / "slices.json").read_text())[arch]["kernel_sha256"]
    require(digest(elf) == expected, "kernel symbols do not match boot image")
    disk = directory / "layer.ext4"
    trace = directory/"glenda.trace"
    trace.write_bytes(b"all\n")
    fixture = prepare_layer(arch, disk, None, {"/etc/glenda.trace": trace})
    before = inspect(disk)
    sentinel = "glenda_" + secrets.token_hex(16)
    with tempfile.TemporaryDirectory(prefix="glenda-cut-", dir="/tmp") as work:
        sock = Path(work) / "gdb"
        extra = ["-S", "-gdb", f"unix:{sock},server=on,wait=off"]
        with Guest(arch, directory / "A", disk, image, extra=extra) as guest:
            hit = cut(guest, sock, elf, sentinel)
    crash = inspect(disk, (sentinel + "\n").encode())
    require(crash["sequence"] == before["sequence"] == hit["sequence"]
            and crash["blocks"] == hit["blocks"] and crash["home_sha256"] == before["home_sha256"],
            "checkpoint or unexpected transaction before power cut")
    interrupted = digest(disk)
    with Guest(arch, directory / "B", disk, image) as guest:
        guest.expect("/ # ")
        _, result = guest.command("cat /var/tmp/crash")
        require(sentinel in result.splitlines(), "replay did not restore sentinel")
        guest.expect("/ # ")
        guest.command("sync")
        guest.expect("/ # ")
        guest.send("exit 0")
        guest.finish()
    first = json.loads((directory / "A/launch.json").read_text())
    killed = json.loads((directory / "A/result.json").read_text())
    second = json.loads((directory / "B/launch.json").read_text())
    require(first["layer"] == fixture["initial_sha256"]
            and killed["layer"] == interrupted == second["layer"]
            and first["image"] == second["image"] and first["manifest"] == second["manifest"],
            "media changed between boots")
    end = inspect(disk)
    require(end["sequence"] != crash["sequence"], "journal sequence did not advance")
    with (directory / "fsck.log").open("xb") as log:
        sp.run(["e2fsck", "-fn", disk], stdout=log, stderr=sp.STDOUT, check=True)
    report = dict(arch=arch, kernel_sha256=expected, image_sha256=first["image"],
                  fixture=fixture, before=before, breakpoint=hit,
                  crash=crash, interrupted_sha256=interrupted, sentinel=sentinel,
                  recovered=end, final_sha256=digest(disk), fsck=0)
    (directory / "recovery.json").write_text(json.dumps(report, indent=2) + "\n")
    return report
