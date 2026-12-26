"""Reject modified resident bindings on all media ISAs using the signed universal ESP."""

import argparse
import json
from pathlib import Path
import subprocess as sp
import sys
import tempfile

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "alpine"))
from console import Guest, IMAGE, copy_layer, digest, require
from media import media_arches, TARGET, read


def mutations(raw):
    bindings = json.loads(raw)["bindings"]
    catalog = bindings["catalog"]
    require(len(bytes.fromhex(catalog)) == 32, "invalid original catalog")
    changed = ("1" if catalog[0] == "0" else "0") + catalog[1:]
    yield "catalog", catalog, changed, "unapproved module catalog"

    # Remove an allowed VFS method, then separately widen the block device mask.
    routes = bindings["routes"]
    vfs, = (row for row in routes if row[:2] == [9, 4])
    device, = (row for row in routes if row[:2] == [5, 6])
    require(vfs[2] & 4 and vfs[2] != 4 and device[2] == 0x70, "unexpected source routes")
    yield "vfs", vfs, [9, 4, vfs[2] ^ 4], "unapproved module catalog"
    yield "device", device, [5, 6, device[2] | 2], "invalid privileged method set"


def reject(arch, image, expected):
    directory = image / arch
    with Guest(arch, directory, disk=None, image=image) as guest:
        guest.expect("GLENDA:ENTRY")
        guest.expect("GLENDA:FAIL", expect_failure=True)
        guest.shutdown()
    log = directory / "serial.log"
    lines = log.read_bytes().splitlines()
    failures = [line for line in lines if line.startswith(b"GLENDA:FAIL")]
    require(failures == [expected.encode()] and lines.index(b"GLENDA:ENTRY") <
            lines.index(expected.encode()), f"wrong rejection stage or reason in {log}")
    require(not any(marker in guest.serial for marker in
                    (b"GLENDA:APPROVED", b"GLENDA:MODULE", b"GLENDA:RESIDENT",
                     b"GLENDA:BLOCK_READ", b"GLENDA:USER", b"GLENDA:PASS")),
            f"unexpected service execution in {log}")
    print(arch, expected, log, flush=True)
    return log


def run(image, output, *, arch=None):
    arches = media_arches(image, arch)
    source = image / "glenda.img"
    original = digest(source)
    raw = read(source, "Glenda/boot.index")
    if output is None:
        output = Path(tempfile.mkdtemp(prefix="bindings-reject-", dir=TARGET))
    else:
        output = output.resolve()
        output.mkdir(parents=True, exist_ok=False)
    results = []
    for label, before, after, reason in mutations(raw):
        directory = output / label
        directory.mkdir()
        disk = directory / "glenda.img"
        copy_layer(source, disk)
        index = directory / "boot.index"
        old, new = (json.dumps(value, separators=(",", ":")).encode() for value in (before, after))
        require(raw.count(old) == 1, f"ambiguous mutation for {label}")
        index.write_bytes(raw.replace(old, new))
        sp.run(["mcopy", "-o", "-i", f"{disk}@@1048576", index, "::/Glenda/boot.index"], check=True)
        require(read(disk, "Glenda/boot.index") == index.read_bytes(), "ESP readback mismatch")
        modified = digest(disk)
        require(modified != original, "unchanged ESP")
        expected = "GLENDA:FAIL " + reason
        for arch in arches:
            log = reject(arch, directory, expected)
            results.append(dict(arch=arch, case=label, before=before, after=after,
                                original_sha256=original, modified_sha256=modified,
                                expected=expected, serial=str(log.relative_to(output)),
                                serial_sha256=digest(log)))
    require(digest(source) == original, "source ESP changed")
    (output / "results.json").write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", type=Path, default=IMAGE)
    parser.add_argument("--output", type=Path,
                        help="new directory for modified ESPs and boot evidence")
    parser.add_argument("--arch", help="boot only this ISA after validating the shared image")
    args = parser.parse_args()
    run(args.image.resolve(), args.output, arch=args.arch)
