#!/usr/bin/env python3
"""Compare the actual Glenda shared newc archive with every staged build input."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import struct


ARCH = {"x86_64": 62, "aarch64": 183, "riscv64": 243, "loongarch64": 258}
IMAGES = {"init", "bin/busybox", "bin/sh", "usr/sbin/nginx", "lib/ld-glenda.so.1", "lib/libprobe.so"}


def require(condition, name):
    if not condition:
        raise ValueError(f"shared root mismatch at {name}")


def fatelf(name, data, stage, targets):
    # Read records in machine order. Check each gap and all bytes extending
    # through the last slice so neither an extra image nor a trailer can hide.
    end = 8 + 24 * len(ARCH)
    require(len(data) >= end and data[:8] == struct.pack("<IHBB", 0x1F0E70FA, 1, len(ARCH), 0), name)
    slices = {}
    for index, (arch, machine) in enumerate(ARCH.items()):
        elf = (stage/arch/name).read_bytes()
        digest = sha256(elf).hexdigest()
        ident = f"{arch}/{name}"
        require(elf[:6] == b"\x7fELF\x02\x01" and len(elf) >= 64, ident)
        require(struct.unpack_from("<HH", elf, 16) == (3, machine), ident)
        require(targets[arch]["files"][name]["sha256"] == digest, ident)
        offset = (end + 4095) & ~4095
        record = struct.unpack_from("<H2sIQQ", data, 8 + 24 * index)
        require(record == (machine, elf[7:9], 0x102, offset, len(elf)), ident)
        require(not any(data[end:offset]) and data[offset:offset+len(elf)] == elf, ident)
        end = offset + len(elf)
        slices[arch] = dict(offset=offset, bytes=len(elf), sha256=digest)
    require(end == len(data), name)
    return slices


def unpack(raw, stage, manifest):
    shared, targets = manifest["data"], manifest["targets"]
    require(set(targets) == set(ARCH) and IMAGES.isdisjoint(shared), "manifest")
    for arch, target in targets.items():
        require(set(target["files"]) == IMAGES, arch)
    # Derive the allowed paths from the local staging tree, never from
    # untrusted archive names. newc records must be unique and sorted.
    paths = {str(p.relative_to(stage)) for p in stage.rglob("*") if p.is_file()}
    require(paths == set(shared) | {f"{a}/{name}" for a in ARCH for name in IMAGES}, "staging tree")
    names = sorted(set(shared) | IMAGES)
    results = {}
    pos = 0
    for index, name in enumerate(names + ["TRAILER!!!"], 1):
        require(raw[pos:pos+6] == b"070701" and len(raw) >= pos + 110, name)
        fields = [int(raw[i:i+8], 16) for i in range(pos+6, pos+110, 8)]
        length = fields[6]
        path = name.encode() + b"\0"
        terminal = index > len(names)
        inode = 0 if terminal else index
        mode = 0 if terminal else 0o100555 if name in IMAGES else 0o100444
        require(fields == [inode, mode, 0, 0, 1, 0, length, 0, 0, 0, 0, len(path), 0], name)
        pos += 110
        begin = (pos + len(path) + 3) & ~3
        end = begin + length
        require(raw[pos:pos+len(path)] == path and not any(raw[pos+len(path):begin]), name)
        pos = (end + 3) & ~3
        require(pos <= len(raw) and not any(raw[end:pos]), name)
        data = raw[begin:end]
        if terminal:
            require(length == 0 and pos == len(raw), name)
        elif name in IMAGES:
            results[name] = fatelf(name, data, stage, targets)
        else:
            require(data == (stage/name).read_bytes() and sha256(data).hexdigest() == shared[name], name)
    return results


def check_mutations(raw, stage, manifest):
    # Only change an in-memory copy. Bypass the top-level hash so these
    # checks exercise record validation, even for a rehashed archive.
    name = b"bin/busybox\0"
    base = (raw.index(name) + len(name) + 3) & ~3
    first = struct.unpack_from("<Q", raw, base + 16)[0]
    config = b"usr/local/nginx/conf/nginx.conf\0"
    shared = (raw.index(config) + len(config) + 3) & ~3
    changes = {
        "cpio-mode": 14,
        "cpio-path": raw.index(name),
        "fatelf-count": base + 6,
        "fatelf-machine": base + 8,
        "fatelf-offset": base + 16,
        "fatelf-gap": base + 8 + 24 * len(ARCH),
        "fatelf-content": base + first + 64,
        "shared-config": shared,
        "cpio-trailer": len(raw)-1,
    }
    rejected = []
    for label, position in changes.items():
        trial = bytearray(raw)
        trial[position] ^= 1
        try:
            unpack(trial, stage, manifest)
        except ValueError:
            rejected.append(label)
        else:
            raise RuntimeError(f"accepted modified {label}")
    return rejected


def audit(output):
    images = output/"images"
    build = (images/"glenda-build.json").read_bytes()
    manifest = json.loads(build)
    raw = (images/"glenda.cpio").read_bytes()
    digest = sha256(raw).hexdigest()
    require(manifest["rootfs"] == digest, "rootfs digest")
    slices = unpack(raw, images/"glenda", manifest)
    rejected = check_mutations(raw, images/"glenda", manifest)
    return dict(rootfs=digest, bytes=len(raw), rejected=rejected, build_sha256=sha256(build).hexdigest(),
                buildroot=manifest["buildroot"], sources=manifest["sources"], tools=manifest["tools"],
                inputs=manifest["inputs"], shared=manifest["data"], slices=slices)


def compare(left, right):
    """Compare two independent builds, including every slice before packing."""
    first, second = audit(left), audit(right)
    require(not left.samefile(right), "same build directory")
    paths = [Path("images/glenda")/arch/name for arch in ARCH for name in sorted(IMAGES)]
    paths.extend(Path("images/glenda")/name for name in sorted(first["shared"]))
    paths.extend(Path("images")/name for name in ("glenda.cpio", "glenda-build.json", "glenda-views.json"))
    for rel in paths:
        a, b = left/rel, right/rel
        require(not a.samefile(b) and a.read_bytes() == b.read_bytes(), str(rel))
    require(first == second, "independent replay")
    first["compared"] = dict(builds=2, slices=len(ARCH)*len(IMAGES), shared=len(first["shared"]),
                             archive=True, manifest=True, views=True)
    return first


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path, help="Buildroot output directory after GLENDA_XTASK packaging")
    parser.add_argument("--compare", type=Path, help="require byte-identical files in another independent build")
    args = parser.parse_args()
    result = compare(args.output, args.compare) if args.compare else audit(args.output)
    print(json.dumps(result, sort_keys=True, indent=2))
