"""Bind the guest reports to the exact shared disks, logs and root data."""

import argparse
import hashlib
import json
from pathlib import Path
import struct

from debug import native_transcript
from media import (REJECTIONS, TARGET, USER_CALL, USER_SHORT, check_amd64_aps, check_rejected,
                   check_remote_calls, check_rootless, check_slices, media_arches)


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def extras(target, directory, arch, metadata):
    """Replay the separate no-data, rejection and GDB boots."""
    elf = target / "bin" / f"glenda-{arch}-uefi" / "debug" / arch / "system/kernel.elf"
    if sha256(elf) != metadata["kernel_sha256"]:
        raise ValueError(f"debug ELF differs from shared kernel for {arch}")
    entry = hex(struct.unpack_from("<Q", elf.read_bytes(), 24)[0])
    debug_disk = target / "image" / f"glenda-{arch}-uefi" / "debug" / arch / "glenda.img"
    check_slices(debug_disk, {arch: metadata}, [arch])
    debug_sha256 = sha256(debug_disk)
    captures = {}
    for cpus in ((1, 4, 8) if arch == "x86_64" else (1, 8)):
        log = directory / f"cpus-{cpus}.log"
        check_rootless(arch, cpus, log, sparse=cpus == 4)
        captures[log.stem] = sha256(log)
    for label, _, expected in REJECTIONS:
        log = directory / f"reject-{label}.log"
        check_rejected(log, label, expected)
        captures[log.stem] = sha256(log)
    for fallback in ((False, True) if arch == "riscv64" else (False,)):
        name = "asid-fallback" if fallback else "debug"
        folder = directory / name if fallback else directory
        serial, gdb = folder / "debug.log", folder / "gdb.log"
        check_rootless(arch, 1 if fallback else 4, serial)
        records = gdb.read_text(errors="replace").splitlines()
        captures[name] = dict(esp_sha256=debug_sha256, serial_sha256=sha256(serial), gdb_sha256=sha256(gdb),
                              entry=entry, registers=native_transcript(arch, records, entry, fallback))
    return captures


def verify(target, arch, profile, image, metadata):
    directory = target / "reports" / f"glenda-{arch}-uefi" / profile / arch
    log = directory / "boot.log"
    report = json.loads((directory / "boot.json").read_bytes())
    root = target / "alpine" / arch / "base.ext4"
    with root.open("rb") as disk:
        block = hashlib.sha256(disk.read(4096)).hexdigest()
    expected = {
        "isa": arch,
        "cpus": 4,
        "result": "boot-passed",
        "esp_sha256": image,
        "serial_sha256": sha256(log),
        "attached_disk_sha256": sha256(root),
        "verified_block_sha256": block,
    }
    for key, value in expected.items():
        if report.get(key) != value:
            raise ValueError(f"{directory} has a missing or stale {key}")
    lines = log.read_text(errors="replace").splitlines()
    check_remote_calls(lines, expected["cpus"], log)
    if arch == "x86_64":
        check_amd64_aps(lines, expected["cpus"], log)
    required = ["GLENDA:MODULE execution", "GLENDA:UNLOAD execution",
                "GLENDA:MODULE virtio-blk", f"GLENDA:BLOCK_READ {block}",
                "GLENDA:UNLOAD virtio-blk", USER_CALL, USER_SHORT, "GLENDA:USER_REPLY",
                "GLENDA:USER_CANCEL", "GLENDA:PASS"]
    if [line for line in lines if line in required] != required:
        raise ValueError(f"{log} does not show one complete guest run")
    if profile == "debug":
        expected["additional_boots"] = extras(target, directory, arch, metadata)
    print(f"{arch} {profile} verified ESP {image} and block {block}")
    return expected


def collect(target):
    results = {}
    expected = None
    for profile in ("debug", "release"):
        directory = target / "image/glenda-uefi" / profile / "universal"
        arches = media_arches(directory)
        if expected is not None and arches != expected:
            raise ValueError("debug and release images cover different architectures")
        expected = arches
        image = sha256(directory / "glenda.img")
        slices = json.loads((directory / "slices.json").read_bytes())
        results[profile] = [verify(target, arch, profile, image, slices[arch])
                            for arch in arches]
    return (json.dumps(results, indent=2) + "\n").encode()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", type=Path, default=TARGET)
    parser.add_argument("--sha256", help="replay a trusted boot-matrix.json without overwriting it")
    args = parser.parse_args()
    summary = args.target / "reports" / "boot-matrix.json"
    data = collect(args.target)
    digest = hashlib.sha256(data).hexdigest()
    if args.sha256 is not None:
        if digest != args.sha256 or summary.read_bytes() != data:
            parser.error("boot matrix differs from logs or expected digest")
        print("Replayed", digest, summary)
        return
    temporary = summary.with_suffix(".tmp")
    temporary.write_bytes(data)
    temporary.replace(summary)
    print(digest, summary)


if __name__ == "__main__":
    main()
