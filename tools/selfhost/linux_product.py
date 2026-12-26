"""Check a Linux 6.12 tinyconfig build inside Glenda and on the exported files."""
import argparse
import hashlib
from pathlib import Path
import struct

GUEST_ARCH = {"aarch64": "arm64", "x86_64": "x86_64", "riscv64": "riscv",
              "loongarch64": "loongarch"}
TARGETS = {
    "loongarch": (258, "arch/loongarch/boot/vmlinux.efi"),
    "riscv": (243, "arch/riscv/boot/Image"),
    "arm64": (183, "arch/arm64/boot/Image"),
    "x86_64": (62, "arch/x86/boot/bzImage"),
}


def check(ok, message):
    if not ok:
        raise ValueError(message)


def artifacts(arch):
    return (".config", "vmlinux", TARGETS[arch][1])


def elf_entry(path, machine, prefix=None):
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
                if flags & 1 and base <= entry < base + length:
                    executable = True
                    if prefix is not None:
                        # Match the bytes at the ELF entry, not just the container header.
                        check(entry - base + len(prefix) <= length, "short ELF entry")
                        next_header = stream.tell()
                        stream.seek(start + entry - base)
                        check(stream.read(len(prefix)) == prefix, "Image differs from ELF entry")
                        stream.seek(next_header)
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
    with (root / image).open("rb") as stream:
        header = stream.read(1024)
        check(len(header) == 1024 and stream.read(1), "truncated kernel image")
    prefix = None
    if arch == "loongarch":
        check({"CONFIG_MACH_LOONGSON64=y", "CONFIG_EFI=y", "CONFIG_EFI_STUB=y",
               "# CONFIG_RELOCATABLE is not set"} <= config and
              not {"CONFIG_RELOCATABLE=y", "CONFIG_RANDOMIZE_BASE=y", "CONFIG_EFI_ZBOOT=y"} & config,
              "wrong LoongArch EFI configuration")
        # Linux 6.12 arch/loongarch/kernel/{head.S,efi-header.S,vmlinux.lds.S}.
        # The EFI entry RVA differs from kernel_entry, recorded as a physical address.
        physical, size, load = struct.unpack_from("<QQQ", header, 8)
        magic, pe = struct.unpack_from("<II", header, 56)
        length = (root / image).stat().st_size
        check(header[:2] == b"MZ" and magic == 0x818223CD and pe == 64
              and header[pe:pe+6] == b"PE\0\0\x64\x62"
              and struct.unpack_from("<H", header, pe+24)[0] == 0x20B
              and struct.unpack_from("<H", header, pe+92)[0] == 10
              and 0 < struct.unpack_from("<I", header, pe+40)[0] < length
              and load == 0x200000 and size >= length and physical % 4 == 0
              and 0 < physical-load <= length-64, "invalid LoongArch EFI image")
        with (root / image).open("rb") as stream:
            stream.seek(physical-load)
            prefix = stream.read(64)
    elif arch == "arm64":
        check(header[56:60] == b"ARM\x64", "invalid arm64 Image")
    elif arch == "riscv":
        check({"CONFIG_ARCH_RV64I=y", "CONFIG_MMU=y", "CONFIG_RISCV_SBI=y"} <= config
              and not {"CONFIG_RISCV_M_MODE=y", "CONFIG_32BIT=y", "CONFIG_ARCH_RV32I=y"} & config,
              "wrong RV64 supervisor configuration")
        # Linux 6.12 arch/riscv/kernel/head.S. The effective size includes BSS.
        offset, size, flags, version = struct.unpack_from("<QQQI", header, 8)
        check(offset == 0x200000 and size >= (root / image).stat().st_size
              and flags == 0 and version == 2 and header[48:60] == b"RISCV\0\0\0RSC\x05",
              "invalid RV64 Image")
        prefix = header[:64]
    else:
        check(header[510:512] == b"\x55\xaa" and header[514:518] == b"HdrS"
              and header[566] & 1, "invalid 64-bit x86 boot image")
    entry = elf_entry(root / "vmlinux", machine, prefix)
    if arch == "loongarch":
        check(entry == 0x9000000000000000 + physical, "LoongArch EFI and ELF entry mismatch")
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
