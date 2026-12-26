#!/usr/bin/env python3
"""Inspect the four-ISA Alpine release disk and stage only public files."""
import argparse
import json
from pathlib import Path
import re
import shutil
import struct
import subprocess as sp
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tests/alpine"))
import accept
from console import IMAGE, digest, require

MACHINES = {"aarch64": 0xAA64, "loongarch64": 0x6264, "riscv64": 0x5064, "x86_64": 0x8664}
ASSETS = ("glenda.img.zst", "kernel.fatelf.zst", "boot.index", "manifest.json")


def check_loader(data, machine):
    pe, = struct.unpack_from("<I", data, 60)
    require(data[:2] == b"MZ" and struct.unpack_from("<4sH", data, pe) == (b"PE\0\0", machine)
            and struct.unpack_from("<H", data, pe + 24)[0] == 0x20B
            and struct.unpack_from("<H", data, pe + 24 + 68)[0] == 10,
            "expected a native PE32+ EFI application")


def check_disk(image):
    disk = image / "glenda.img"
    sp.run(["sfdisk", "--verify", disk], check=True)
    require(set(accept.media.media_arches(image)) == set(MACHINES), "incomplete release disk")
    # An empty emulator list skips host inventory only. inspect still reads the
    # ESP and compares all 100 ELF slices with the independent build products.
    product = accept.inspect(image, [])
    catalog = product["catalog"]
    require(catalog["kernel"] == "kernel.fatelf" and len(catalog["modules"]) == 24
            and re.fullmatch("[0-9a-f]{128}", catalog["approval"])
            and all(row["id"] == i and row["file"] == f"m{i:07}.fat"
                    for i, row in enumerate(catalog["modules"], 2)), "invalid boot catalog")
    for arch, row in product["slices"].items():
        check_loader((image / row["loader"]).read_bytes(), MACHINES[arch])
    table = json.loads(sp.check_output(["sfdisk", "-J", disk]))["partitiontable"]
    part, = table["partitions"]
    require(table["sectorsize"] == 512 and disk.stat().st_size == (part["size"] + 4096) * 512,
            "unexpected disk geometry")
    with tempfile.TemporaryDirectory() as tmp:
        esp = Path(tmp) / "esp.fat"
        sp.run(["dd", f"if={disk}", f"of={esp}", "bs=512", f"skip={part['start']}",
                f"count={part['size']}", "status=none"], check=True)
        sp.run(["fsck.fat", "-n", esp], check=True)
    return product


def package(image, output, revision):
    require(re.fullmatch("[a-f0-9]{40}", revision), "expected a full Git commit")
    product = check_disk(image)
    output.parent.mkdir(parents=True, exist_ok=True)
    require(not output.exists() and not output.is_symlink(), "release directory already exists")
    with tempfile.TemporaryDirectory(dir=output.parent) as tmp:
        stage = Path(tmp) / "public"
        stage.mkdir()
        for name in ("glenda.img", "kernel.fatelf"):
            archive = stage / (name + ".zst")
            sp.run(["zstd", "-q", "-T2", "-10", image / name, "-o", archive], check=True)
            restored = Path(tmp) / name
            sp.run(["zstd", "-dq", archive, "-o", restored], check=True)
            require(digest(restored) == digest(image / name), "compressed output changed")
        shutil.copyfile(image / "boot.index", stage / "boot.index")
        manifest = dict(format="glenda-kernel-image-1", revision=revision, profile="release",
                        product="glenda-alpine", slices=product["slices"],
                        modules=[row["name"] for row in product["catalog"]["modules"]],
                        bindings=product["catalog"]["bindings"]["catalog"],
                        root_disk="separate per-ISA Alpine ext4",
                        files={name: dict(sha256=digest(image / name), bytes=(image / name).stat().st_size)
                               for name in ("glenda.img", "kernel.fatelf", "boot.index")})
        (stage / "manifest.json").write_text(json.dumps(manifest, indent=2, sort_keys=True) + "\n")
        (stage / "SHA256SUMS").write_text("".join(f"{digest(stage / f)}  {f}\n" for f in ASSETS))
        sp.run(["sha256sum", "--strict", "--check", "SHA256SUMS"], cwd=stage, check=True)
        stage.rename(output)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--revision", required=True)
    parser.add_argument("--image", type=Path, default=IMAGE)
    parser.add_argument("--output", type=Path, default=ROOT / "target/release-image")
    args = parser.parse_args()
    package(args.image, args.output, args.revision)
