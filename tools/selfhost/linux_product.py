"""Check a Linux 6.12 tinyconfig build inside Glenda and on the exported files."""
import argparse
import hashlib
from pathlib import Path
import struct

TARGETS = {
    "arm64": (183, "arch/arm64/boot/Image"),
    "x86_64": (62, "arch/x86/boot/bzImage"),
}


def check(ok, message):
    if not ok:
        raise ValueError(message)


def artifacts(arch):
    return (".config", "vmlinux", TARGETS[arch][1])


def elf_entry(path, machine):
    size = path.stat().st_size
    with path.open("rb") as stream:
        header = stream.read(64)
        check(len(header) == 64 and header.startswith(b"\x7fELF\x02\x01\x01"),
              "invalid little-endian ELF64 header")
        kind, cpu, version, entry, offset = struct.unpack_from("<HHIQQ", header, 16)
        stride, count = struct.unpack_from("<HH", header, 54)
        check(kind in (2, 3) and version == 1 and cpu == machine and entry,
              "wrong vmlinux architecture or entry")
        check(stride == 56 and count and 64 <= offset <= size - stride * count,
              "invalid vmlinux program header table")
        stream.seek(offset)
        executable = False
        for _ in range(count):
            kind, flags, start, va, pa, length, mem, _ = struct.unpack("<II6Q", stream.read(stride))
            if kind == 1:
                check(length <= mem and start + length <= size, "truncated vmlinux segment")
                # The 64-bit x86 kernel uses the physical entry address.
                base = pa if machine == 62 else va
                executable |= bool(flags & 1) and base <= entry < base + length
        check(executable, "vmlinux entry is outside executable file data")
    return entry


def verify(root, arch):
    machine, image = TARGETS[arch]
    names = artifacts(arch)
    sums = {}
    for name in names:
        path = root / name
        check(path.is_file() and path.resolve() == root.resolve() / name, "invalid Linux output " + name)
        with path.open("rb") as stream:
            sums[name] = hashlib.file_digest(stream, "sha256").hexdigest()
    config = set((root / ".config").read_text().splitlines())
    check({f"# Linux/{arch} 6.12.0 Kernel Configuration", "CONFIG_64BIT=y",
           f"CONFIG_{arch.upper()}=y"} <= config, "wrong Linux configuration")
    entry = elf_entry(root / "vmlinux", machine)
    with (root / image).open("rb") as stream:
        header = stream.read(1024)
        check(len(header) == 1024 and stream.read(1), "truncated kernel image")
    if arch == "arm64":
        check(header[56:60] == b"ARM\x64", "invalid arm64 Image")
    else:
        check(header[510:512] == b"\x55\xaa" and header[514:518] == b"HdrS"
              and header[566] & 1, "invalid 64-bit x86 boot image")
    return dict(arch=arch, machine=machine, entry=hex(entry), sha256=sums)


def checksums(record):
    return "".join(f"{digest}  {name}\n" for name, digest in record["sha256"].items()).encode()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=TARGETS)
    parser.add_argument("directory", type=Path, nargs="?", default=Path.cwd())
    args = parser.parse_args()
    record = verify(args.directory, args.arch)
    print(f"Verified {args.arch} ELF64 machine={record['machine']} and {TARGETS[args.arch][1]}")
