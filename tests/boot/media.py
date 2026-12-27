"""Read back the common disk, compare base kernels and test rejection in QEMU."""

import argparse
import hashlib
import json
import os
import re
from pathlib import Path
import shutil
import struct
import subprocess as sp
import tempfile
import time

from qemu_platform import PLATFORMS, check, devices, firmware, firmware_paths, qemu_command

ROOT = Path(__file__).resolve().parents[2]
TARGET = ROOT / "target"
MEDIA = TARGET / "image/glenda-uefi/debug/universal"
USER_CALL = "GLENDA:USER_CALL immediate=66 pending=66 timer=1 ordinary=AGAIN"
USER_SHORT = "GLENDA:USER_SHORT tag=9 immediate=30 pending=30 cookie=41 timer=1"


def read(disk, name):
    return sp.check_output(["mcopy", "-i", f"{disk}@@1048576", f"::/{name}", "-"])


def media_arches(image, only=None):
    """Check every slice before selecting an optional single boot target."""
    slices = json.loads((image / "slices.json").read_bytes())
    check(isinstance(slices, dict) and {"aarch64", "riscv64"} <= slices.keys() <= PLATFORMS.keys(),
          "expected ARM64 and RV64, optionally with AMD64 and LoongArch64")
    if "GLENDA_TEST_ARCHES" in os.environ:
        requested = os.environ["GLENDA_TEST_ARCHES"].split()
        check(len(requested) == len(slices) and set(requested) == slices.keys(),
              "image does not match the requested architecture set")
    arches = sorted(slices, key=lambda arch: PLATFORMS[arch][0])
    disk = image / "glenda.img"
    check_slices(disk, slices, arches)
    if only is not None:
        check(only in arches, "requested architecture missing from shared media")
        return [only]
    return arches


def check_slices(disk, slices, arches):
    check(set(arches) == slices.keys(), "wrong slice set")
    fat = read(disk, "Glenda/kernel.fatelf")
    check(struct.unpack_from("<IHBB", fat) == (0x1F0E70FA, 1, len(arches), 0),
          "kernel FatELF disagrees with slices.json")
    end = 8 + 24 * len(arches)
    for i, arch in enumerate(arches):
        machine, loader, *_ = PLATFORMS[arch]
        isa, abi, version, size, order, zero, offset, length = struct.unpack_from(
            "<HBBBBHQQ", fat, 8 + 24 * i)
        check((isa, abi, version, size, order, zero) == (machine, 0, 0, 2, 1, 0)
              and end <= offset and offset % 4096 == 0 and length > 64 and offset + length <= len(fat),
              f"invalid kernel slice for {arch}")
        end = offset + length
        check(slices[arch] == dict(machine=machine, loader=loader,
                                  kernel_sha256=hashlib.sha256(fat[offset:end]).hexdigest(),
                                  loader_sha256=hashlib.sha256(read(disk, "EFI/BOOT/" + loader)).hexdigest()),
              f"stale slice metadata for {arch}")
    check(end == len(fat), "trailing kernel bytes")


def inspect(*, release=False):
    profile = "release" if release else "debug"
    image = TARGET / "image/glenda-uefi/release/universal" if release else MEDIA
    arches = media_arches(image)
    disk = image / "glenda.img"
    table = json.loads(sp.check_output(["sfdisk", "-J", disk]))["partitiontable"]
    part, = table["partitions"]
    check(table["label"] == "gpt" and part["start"] == 2048 and
          part["type"].upper() == "C12A7328-F81F-11D2-BA4B-00A0C93EC93B", "ESP geometry")
    manifest = json.loads(read(disk, "Glenda/boot.index"))
    for arch in arches:
        loader = PLATFORMS[arch][1]
        check(read(disk, "EFI/BOOT/" + loader) == (image / loader).read_bytes(), loader)
        def kernel(suffix):
            return (TARGET / f"bin/glenda-{arch}-uefi{suffix}/{profile}/{arch}/system/kernel.elf").read_bytes()
        check(kernel("-base") == kernel(""), f"{arch} kernel changed with the module set")
    check([m["name"] for m in manifest["modules"]] == ["execution", "virtio-blk"], "modules")
    for entry in [dict(file=manifest["kernel"], sha256=manifest["sha256"])] + manifest["modules"]:
        data = read(disk, "Glenda/" + entry["file"])
        check(hashlib.sha256(data).hexdigest() == entry["sha256"], "digest")
        check(struct.unpack_from("<IHBB", data) == (0x1F0E70FA, 1, len(arches), 0), "FatELF")
        end = 8 + 24 * len(arches)
        for i, arch in enumerate(arches):
            machine = PLATFORMS[arch][0]
            isa, abi, version, size, order, zero, offset, length = struct.unpack_from(
                "<HBBBBHQQ", data, 8 + 24 * i)
            check((isa, abi, version, size, order, zero) == (machine, 0, 0, 2, 1, 0), "slice type")
            check(end <= offset and offset % 4096 == 0 and length > 64, "range")
            end = offset + length
            elf = data[offset:end]
            expected = ("kernel/" + entry["name"] + "/module.elf"
                        if "name" in entry else "system/kernel.elf")
            check(elf == (TARGET / f"bin/glenda-{arch}-uefi/{profile}/{arch}" / expected).read_bytes(),
                  f"{expected} ELF mismatch")
        check(end == len(data), "trailing bytes")
    print("GPT, ESP, firmware, FatELF, module identities and unchanged base kernels passed")
    return disk, manifest, arches


def log_path(arch, name):
    report = TARGET / f"reports/glenda-{arch}-uefi/debug/{arch}"
    report.mkdir(parents=True, exist_ok=True)
    return report / f"{name}.log"


def check_remote_calls(lines, cpus, log):
    peers = cpus - 1
    expected = ([f"GLENDA:CALL_REMOTE peers={peers} immediate={peers} deferred={peers}"]
                if peers else [])
    actual = [line for line in lines if line.startswith("GLENDA:CALL_REMOTE")]
    check(actual == expected, f"cross-CPU Call records, see {log}")


def check_amd64_aps(lines, cpus, log):
    """Match verified AP identities with the final kernel CR3 and exclude the BSP."""
    roots = [line for line in lines if line.startswith("root=")]
    boot = [line for line in lines if line.startswith("online=")]
    records = [line for line in lines if line.startswith("GLENDA:AP ")]
    check(len(roots) == 1 and len(records) == cpus - 1 and len(boot) == int(cpus > 1),
          f"AMD64 CPU record count, see {log}")
    root = re.fullmatch(rf"root=(0x[0-9a-f]+) direct_bytes=[0-9]+ cpus={cpus}", roots[0])
    check(root and int(root[1], 16) > 0 and int(root[1], 16) % 4096 == 0,
          f"invalid AMD64 kernel root, see {log}")
    check(lines.count("GLENDA:SIPI_RETIRED") == int(cpus > 1),
          f"incorrect AP startup retirement, see {log}")
    if cpus == 1:
        return
    bsp = re.fullmatch(rf"online={cpus} boot_hwid=([0-9]+)", boot[0])
    check(bsp, f"missing APIC BSP, see {log}")
    ids = {int(bsp[1])}
    for index, line in enumerate(records, 1):
        entry = re.fullmatch(rf"GLENDA:AP index={index} apic=([0-9]+) root={root[1]}", line)
        check(entry and int(entry[1]) < 0xffffffff and int(entry[1]) not in ids,
              f"wrong APIC ID or kernel root, see {log}")
        ids.add(int(entry[1]))


def check_loongarch_aps(lines, cpus):
    root = next((line.split()[0] for line in lines if line.startswith("root=")), "")
    check(re.fullmatch(r"root=0x[0-9a-f]+", root) and int(root[5:], 16) > 0
          and not int(root[5:], 16) % 4096, "invalid LoongArch kernel root")
    ap = [line for line in lines if line.startswith("GLENDA:AP ")]
    check(ap == [f"GLENDA:AP index={i} cpuid={i} {root} stack=private timer=irq"
                 for i in range(1, cpus)], "AP identity, root, stack or local timer")
    retired = [line for line in lines if line.startswith("GLENDA:AP_RETIRED ")]
    expected = [f"GLENDA:AP_RETIRED peers={cpus - 1}"] if cpus > 1 else []
    check(retired == expected, "incorrect AP bootstrap retirement")
    if retired:
        online = f"online={cpus} boot_hwid=0"
        check(online in lines and lines.index(ap[-1]) < lines.index(retired[0]) < lines.index(online),
              "incorrect AP bootstrap retirement order")


def check_rootless(arch, cpus, log, sparse=False):
    lines = log.read_text(errors="replace").splitlines()
    roots = [line for line in lines if line.startswith("root=")]
    check(len(roots) == 1 and roots[0].endswith(f" cpus={cpus}"), f"CPU count, see {log}")
    check(lines.count("GLENDA:SMP") == int(cpus > 1), f"SMP state, see {log}")
    check_remote_calls(lines, cpus, log)
    if arch == "loongarch64":
        check_loongarch_aps(lines, cpus)
    if arch == "x86_64":
        check_amd64_aps(lines, cpus, log)
        if sparse:
            ids = {int(line.split(" apic=")[1].split()[0]) for line in lines
                   if line.startswith("GLENDA:AP ")}
            check(ids == {1, 2, 4}, f"non-contiguous APIC IDs, see {log}")
    online = [s for s in lines if s.startswith("online=")]
    check(len(online) == int(cpus > 1) and all(s.startswith(f"online={cpus} boot_hwid=") for s in online),
          f"wrong CPU acknowledgements, see {log}")
    check(not any(s.startswith(("GLENDA:FAIL", "GLENDA:BLOCK_READ")) for s in lines),
          f"unexpected failure or data disk, see {log}")
    check(lines[-6:] == [USER_CALL, USER_SHORT, "GLENDA:USER_REPLY", "GLENDA:USER_CANCEL",
                         "GLENDA:USER", "GLENDA:PASS"], f"missing IPC, see {log}")


def topology(disk, arches):
    """Boot the unmodified universal disk with no root data device."""
    with tempfile.TemporaryDirectory(dir=TARGET) as directory:
        for arch in arches:
            for cpus in {"x86_64": (1, 4, 8)}.get(arch, (1, 8)):
                log = log_path(arch, f"cpus-{cpus}")
                cmd = firmware(arch, disk, Path(directory), cpus)
                if arch == "x86_64" and cpus == 4:
                    # Q35 assigns APIC IDs 0,1,2,4. Catch use of the ordinal as an APIC ID.
                    cmd[cmd.index("-smp") + 1] = "cpus=4,maxcpus=6,sockets=2,cores=3,threads=1"
                with log.open("wb") as stream:
                    sp.run(cmd, stdin=sp.DEVNULL,
                           stdout=stream, stderr=sp.STDOUT, timeout=90, check=True)
                check_rootless(arch, cpus, log, sparse=arch == "x86_64" and cpus == 4)
                print(arch, cpus, "CPUs passed without a root disk", log)


def check_rejected(log, label, expected, state="replay"):
    output = log.read_bytes()
    check(output.count(expected) == 1 and b"GLENDA:MODULE " not in output and b"GLENDA:PASS" not in output,
          f"unexpected {label} rejection ({state}), see {log}")
    check((b"GLENDA:ENTRY" in output) == (label == "approval"), f"wrong rejection stage, see {log}")


def reject(arch, disk, tmp, label, expected):
    log = log_path(arch, f"reject-{label}")
    cmd = firmware(arch, disk, tmp, 1 if arch == "loongarch64" else 4)
    # Keep the negative tests deterministic. RV64 EDK II has occasionally
    # stopped in its boot menu under MTTCG before reaching either loader.
    # Normal boots and topology() continue to use concurrent vCPUs.
    if arch == "riscv64":
        cmd.extend(["-accel", "tcg,thread=single"])
    with log.open("wb") as stream:
        proc = sp.Popen(cmd, stdin=sp.DEVNULL, stdout=stream, stderr=sp.STDOUT)
        try:
            deadline = time.monotonic() + 75
            while proc.poll() is None and time.monotonic() < deadline:
                if expected in log.read_bytes():
                    break
                time.sleep(0.1)
            state = (f"exit {proc.returncode}" if proc.returncode is not None else
                     "timeout" if time.monotonic() >= deadline else "running")
        finally:
            if proc.poll() is None:
                proc.kill()
            proc.wait()
    check_rejected(log, label, expected, state)
    print(arch, label, "rejected", log)


REJECTIONS = (
    ("digest", "m0000002.fat", b"boot payload SHA-256 mismatch"),
    ("approval", "boot.index", b"GLENDA:FAIL unapproved module catalog"),
)


def negative(original, manifest, arches):
    with tempfile.TemporaryDirectory(dir=TARGET) as directory:
        tmp = Path(directory)
        disk = tmp / "changed.img"
        for label, name, expected in REJECTIONS:
            shutil.copyfile(original, disk)
            file = tmp / name
            data = bytearray(read(disk, "Glenda/" + name))
            if label == "digest":
                data[-1] ^= 1
            else:
                pos = data.index(manifest["approval"].encode())
                data[pos] = ord("b") if data[pos] == ord("a") else ord("a")
            file.write_bytes(data)
            sp.run(["mcopy", "-o", "-i", f"{disk}@@1048576", file, f"::/Glenda/{name}"], check=True)
            for arch in arches:
                reject(arch, disk, tmp, label, expected)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--negative", action="store_true")
    parser.add_argument("--topology", action="store_true")
    args = parser.parse_args()
    artifacts = inspect()
    if args.negative:
        negative(*artifacts)
    if args.topology:
        topology(artifacts[0], artifacts[2])
