#!/usr/bin/env python3
"""Boot a large Alpine root in the Glenda UEFI serial console."""

import argparse
from pathlib import Path
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.dont_write_bytecode = True
sys.path.insert(0, str(ROOT / "tests/boot"))
from media import PLATFORMS, firmware  # noqa: E402


def command(arch, image, disk, temporary, memory_mib=16384, persist=False, trace_events=None):
    """Build QEMU argv with a private vars file. TCG tracing is off by default."""
    media = (image / "glenda.img").resolve(strict=True)
    disk = disk.resolve(strict=True)
    if not disk.is_file() or disk.stat().st_size not in (4 << 30, 6 << 30, 8 << 30):
        raise ValueError("expected a 4, 6 or 8 GiB raw ext4 disk")
    if memory_mib < (disk.stat().st_size >> 20) + 832:
        raise ValueError("insufficient RAM for disk, services and user frames")
    with disk.open("rb") as volume:
        volume.seek(1024)
        sb = volume.read(1024)
        if (sb[56:58] != b"\x53\xef" or int.from_bytes(sb[24:28], "little") != 2
                or int.from_bytes(sb[4:8], "little") * 4096 != disk.stat().st_size):
            raise ValueError("expected a whole-volume ext4 filesystem with 4 KiB blocks")
    if any("," in str(p) for p in (media, disk, temporary)):
        raise ValueError("QEMU drive paths cannot contain commas")
    args = firmware(arch, media, temporary, 1)
    args[args.index("-m") + 1] = str(memory_mib)
    args.extend(["-accel", "tcg"])
    if trace_events:
        events = trace_events.resolve(strict=True)
        if not events.is_file() or "," in str(events):
            raise ValueError("invalid QEMU trace events file")
        args.extend(["-trace", f"events={events}"])
    overlay = "" if persist else "snapshot=on,"
    return args + [
        "-global", "virtio-mmio.force-legacy=false",
        "-object", "rng-random,id=entropy,filename=/dev/urandom",
        "-device", "virtio-rng-device,rng=entropy,bus=virtio-mmio-bus.2",
        "-netdev", "user,id=net0",
        "-device", "virtio-net-device,bus=virtio-mmio-bus.1,netdev=net0,mac=52:54:00:12:34:56",
        "-drive", f"if=none,format=raw,id=root,{overlay}file={disk}",
        "-device", "virtio-blk-device,bus=virtio-mmio-bus.0,drive=root,serial=glenda-root",
    ]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=PLATFORMS)
    parser.add_argument("--image", type=Path, default=ROOT / "target/image/glenda-alpine/release/universal",
                        help="directory containing the universal glenda.img")
    parser.add_argument("--disk", required=True, type=Path, help="large raw Alpine root for this ISA")
    parser.add_argument("--memory-mib", type=int, default=16384, help="guest RAM in MiB (default 16384)")
    parser.add_argument("--trace-events", type=Path,
                        help="optional QEMU events file (default leaves TCG tracing off)")
    parser.add_argument("--persist", action="store_true",
                        help="write to the supplied disk directly (default discards changes on exit)")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        try:
            cmd = command(temporary=Path(tmp), **vars(args))
            if sys.stdin.isatty():
                cmd[cmd.index("-serial") + 1] = "stdio,signal=off"
            return subprocess.run(cmd).returncode
        except (OSError, ValueError) as exc:
            parser.error(str(exc))


if __name__ == "__main__":
    sys.exit(main())
