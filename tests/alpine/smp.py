#!/usr/bin/env python3
"""Exercise AP startup and quiescence before Alpine service execution."""
import argparse
import json
import os
from pathlib import Path
import re
import sys

sys.dont_write_bytecode = True
from console import IMAGE, clean, digest, require
from media import check_amd64_aps, check_loongarch_aps, check_remote_calls
import accept
import system


def verify_startup(arch, cpus, serial, path):
    lines = clean(serial).decode(errors="replace").splitlines()
    check_remote_calls(lines, cpus, path)
    if arch == "x86_64":
        check_amd64_aps(lines, cpus, path)
    elif arch == "loongarch64":
        check_loongarch_aps(lines, cpus)
    peers = cpus - 1
    roots = [line for line in lines if line.startswith("root=")]
    online = [line for line in lines if line.startswith("online=")]
    parked = [line for line in lines if line.startswith("GLENDA:QUIESCENT")]
    require(len(roots) == 1 and roots[0].endswith(f" cpus={cpus}"), "wrong firmware CPU count")
    require(len(online) == 1 and re.fullmatch(rf"online={cpus} boot_hwid=[0-9]+", online[0]),
            "wrong number of acknowledged CPUs")
    require(parked == [f"GLENDA:QUIESCENT peers={peers}"], "incomplete AP quiescence")
    call = f"GLENDA:CALL_REMOTE peers={peers} immediate={peers} deferred={peers}"
    sequence = [roots[0], "GLENDA:APPROVED", call, parked[0], "GLENDA:SMP", online[0]]
    before = [line for line in lines if line in sequence or line.startswith("GLENDA:RESIDENT ")]
    require(before[:len(sequence)] == sequence and len(before) == len(sequence) + 24,
            "AP handshake must precede all resident modules")
    return int(online[0].split("=")[-1])


def check(arch, cpus, directory, image):
    require(cpus in (2, 4, 8), "use the normal Alpine tests for a single CPU")
    if arch == "x86_64" and os.getenv("GLENDA_X86_ACCEL", "tcg") == "kvm":
        require(os.access("/dev/kvm", os.R_OK | os.W_OK), "KVM requested but unavailable")
    product = accept.inspect(image, (arch,))
    report = system.check(arch, directory, image, cpus=cpus)
    boots = {}
    for stage in ("A", "B", "missing"):
        run = directory / stage
        log = run / "serial.log"
        launch, result = [system.read(run / name) for name in ("launch.json", "result.json")]
        cmd = launch["command"]
        require(launch["arch"] == arch and launch["image"] == product["image"]
                and launch["manifest"] == product["manifest"] and result["returncode"] == 0
                and cmd.count("-smp") == 1 and cmd[cmd.index("-smp")+1] == str(cpus)
                and result["serial"] == digest(log), "inconsistent boot evidence")
        raw = log.read_bytes()
        accept.verify_services(raw, product)
        expected = dict(product["products"][arch]["qemu"], cpus=cpus)
        accept.verify_resources(launch, expected, raw, stage != "missing")
        bsp = verify_startup(arch, cpus, raw, log)
        boots[stage] = dict(serial_sha256=result["serial"], boot_hwid=bsp)
    require(report["status"] == "pass", "incomplete Alpine checks")
    system.record(directory / "smp.json", dict(arch=arch, cpus=cpus, image=product["image"],
                  execution="SMP", boots=boots, system_sha256=digest(directory/"system.json")))
    print(arch, cpus, "CPUs, Alpine services, A/B/missing PASS", directory / "smp.json")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=accept.SUPPORTED)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--cpus", type=int, choices=(2, 4, 8), required=True)
    parser.add_argument("--image", type=Path, default=IMAGE)
    args = parser.parse_args()
    check(args.arch, args.cpus, args.directory.resolve(), args.image.resolve())
