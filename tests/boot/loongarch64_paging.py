#!/usr/bin/env python3
"""Observe real LoongArch refill CSRs while booting a large VM under QEMU."""
import argparse
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import sys
import tempfile
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "alpine"))
from console import Guest, IMAGE, TARGET, copy_layer, devices, digest, firmware, require


def request(stream, name, **arguments):
    stream.write(json.dumps(dict(execute=name, arguments=arguments)).encode() + b"\n")
    while True:
        response = json.loads(stream.readline())
        if "event" not in response:
            require("return" in response, f"{name} failed")
            return response["return"]


def sample(stream):
    # Read a consistent quartet. The vCPU must not refill another page
    # halfway through QEMU's register dump.
    request(stream, "stop")
    try:
        raw = request(stream, "human-monitor-command", **{"command-line": "info registers"})
    finally:
        request(stream, "cont")
    fields = [re.findall(rf"\b{key}\s+([0-9a-fA-F]+)\b", raw)
              for key in ("TLBRBADV", "TLBREHI", "TLBRELO0", "TLBRELO1")]
    require(all(len(hits) == 1 for hits in fields), "QEMU did not report the refill CSRs")
    return [int(hits[0], 16) for hits in fields]


def check_pair(values):
    address, hi, even, odd = values
    require((hi & 63) in (12, 20), "unexpected TLB page size")
    if hi & 63 == 12:
        return False
    # With ASID 0 the pair is local, PLV0, coherent, valid, dirty and NX.
    # The low 21 bits cannot include a stale PPN, HUGE or HGLOBAL flag.
    attrs = (1 << 62) | 0x13
    physical = ((1 << 48) - 1) & ~((1 << 21) - 1)
    require(address >> 47 == 0x1ffff, "large user translation")
    require(even & ~physical == attrs, "invalid even kernel translation")
    require(odd == even + (1 << 20), "invalid odd kernel translation")
    return True


def run(image, disk, mib):
    arch = "loongarch64"
    original = digest(disk)
    with tempfile.TemporaryDirectory() as tmp:
        tmp = Path(tmp)
        layer = tmp / "root.ext4"
        copy_layer(disk, layer)
        endpoint = str(tmp / "qmp")

        def launch(isa, media, volume, directory):
            argv = firmware(isa, media / "glenda.img", directory, 1)
            argv[argv.index("-m") + 1] = str(mib)
            return argv + devices(isa, volume) + ["-qmp", f"unix:{endpoint},server=on,wait=off"]

        with Guest(arch, tmp / "boot", layer, image, cmd_builder=launch) as guest:
            guest.expect("GLENDA:ROOT", 150)
            deadline = time.monotonic() + 120
            sizes = set()
            with socket.socket(socket.AF_UNIX) as monitor:
                monitor.settimeout(15)
                monitor.connect(endpoint)
                with monitor.makefile("rwb", buffering=0) as stream:
                    require("QMP" in json.loads(stream.readline()), "missing QMP greeting")
                    request(stream, "qmp_capabilities")
                    while len(sizes) < 2 and b"/ # " not in guest.serial:
                        require(time.monotonic() < deadline and guest.receive(.002), "boot stalled")
                        values = sample(stream)
                        if check_pair(values):
                            sizes.add(20)
                        else:
                            sizes.add(12)
            guest.expect("/ # ", 120)
            require(sizes == {12, 20}, f"incomplete TLB sample {sorted(sizes)}")
            direct = re.findall(rb"^root=0x[0-9a-f]+ direct_bytes=(\d+) cpus=1\r?$", guest.serial, re.M)
            require(len(direct) == 1 and int(direct[0]) > (mib - 512) << 20, "truncated direct map")
            guest.command("test \"$(uname -m)\" = loongarch64")
            guest.send("exit 0")
            guest.finish()
        subprocess.run(["e2fsck", "-fn", layer], check=True, stdout=subprocess.DEVNULL)
    require(digest(disk) == original, "input volume changed")
    print(json.dumps(dict(arch=arch, memory_mib=mib, direct_bytes=int(direct[0]),
                          paired_page_shifts=sorted(sizes), large_plv=0, large_nx=True,
                          image=digest(image / "glenda.img"), disk=original, status="pass"), sort_keys=True))


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", type=Path, default=IMAGE)
    parser.add_argument("--disk", type=Path, default=TARGET / "alpine/loongarch64/system.ext4")
    parser.add_argument("--memory-mib", type=int, choices=(14336, 16384), default=16384)
    args = parser.parse_args()
    run(args.image.resolve(), args.disk.resolve(), args.memory_mib)
