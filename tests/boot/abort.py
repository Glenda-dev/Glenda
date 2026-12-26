"""Check partition cleanup after root device and ext4 admission failures."""

import argparse
import json
from pathlib import Path
import re
import sys
import tempfile

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "alpine"))
from console import Guest, IMAGE, copy_layer, digest, require
from media import media_arches, TARGET

SHORT = 128 << 20
FULL = 256 << 20
LARGE = 4 << 30
CHECKSUM = 1024 + 1020


def mutate(disk, case):
    sizes = {"capacity": SHORT, "arena": LARGE, "checksum": FULL}
    require(case in sizes, "unknown abort scenario")
    with disk.open("r+b") as stream:
        if case in ("capacity", "arena"):
            stream.truncate(sizes[case])
        else:
            stream.seek(CHECKSUM)
            changed = bytes([stream.read(1)[0] ^ 1])
            stream.seek(CHECKSUM)
            stream.write(changed)
            stream.seek(CHECKSUM)
            require(stream.read(1) == changed, "checksum mutation failed")
    require(disk.stat().st_size == sizes[case], "unexpected layer size")


def verify(log, case, expected):
    data = log.read_bytes()
    require(not re.search(rb"GLENDA:(?:STOP_FAILED|ROOT_AUTHORIZED|MOUNT|IMAGE|USER|"
                          rb"ENVIRONMENT_REAPED|MEMORY_RETURNED|FLUSH|COMMIT|DENIED|"
                          rb"MANAGEMENT|FAULT|EXCEPTION|PASS)", data), f"unexpected event in {log}")
    events = re.findall(rb"^GLENDA:(?:PARTITION|DEVICE|BLOCK_ERROR|ROOT_DEVICE|JOURNAL|"
                        rb"BOOT_ABORTED|FAIL)[^\r\n]*", data, re.M)
    partition = re.fullmatch(rb"GLENDA:PARTITION epoch=([1-9]\d*) roles=0x[0-9a-f]+",
                             events[0] if events else b"")
    require(partition, f"missing partition in {log}")
    epoch = int(partition[1])
    sequence = [events[0], b"GLENDA:DEVICE role=6 virtio=2 version=2",
                b"GLENDA:DEVICE role=19 virtio=1 version=2"]
    if case == "capacity":
        # A failed init must report the same errno at the block and host gates.
        if len(events) > 3 and events[3].startswith(b"GLENDA:BLOCK_ERROR"):
            error = re.fullmatch(rb"GLENDA:BLOCK_ERROR op=3 offset=[1-9]\d* bytes=0 status=-5",
                                 events[3])
            require(error, f"unexpected block initialization error in {log}")
            sequence.extend([events[3], b"GLENDA:ROOT_DEVICE bytes=-5"])
        else:
            sequence.append(f"GLENDA:ROOT_DEVICE bytes={SHORT}".encode())
    elif case == "arena":
        sequence.append(f"GLENDA:ROOT_DEVICE bytes={LARGE}".encode())
    else:
        require(case == "checksum", "unknown abort scenario")
        sequence.extend([f"GLENDA:ROOT_DEVICE bytes={FULL}".encode(),
                         b"GLENDA:JOURNAL status=-117"])
    sequence.extend([f"GLENDA:BOOT_ABORTED epoch={epoch} bytes=132120576".encode(),
                     expected.encode()])
    require(events == sequence and data.count(b"GLENDA:BOOT_ABORTED") == 1 and
            data.count(b"GLENDA:FAIL") == 1, f"wrong abort sequence in {log}: {events!r}")
    return [line.decode() for line in events]


def run(image, output, *, arena=False, arch=None):
    arches = media_arches(image, arch)
    if output is None:
        output = Path(tempfile.mkdtemp(prefix="boot-abort-", dir=TARGET))
    else:
        output = output.resolve()
        output.mkdir(parents=True, exist_ok=False)
    results = []
    # Keep the normal two supplement cases and their historical evidence stable.
    cases = (("arena", "resident arena capacity"),) if arena else (
        ("capacity", "root device capacity"), ("checksum", "volume replay"))
    for arch in arches:
        source = TARGET / "alpine" / arch / "system.ext4"
        require(source.stat().st_size == FULL, f"wrong volume size for {arch}")
        original = digest(source)
        for case, reason in cases:
            directory = output / case / arch
            expected = "GLENDA:FAIL " + reason
            with tempfile.TemporaryDirectory(dir=output) as tmp:
                disk = Path(tmp) / "system.ext4"
                copy_layer(source, disk)
                mutate(disk, case)
                modified = digest(disk)
                require(modified != original, "unchanged root layer")
                with Guest(arch, directory, disk, image=image) as guest:
                    guest.expect("GLENDA:ENTRY")
                    guest.expect("GLENDA:FAIL", expect_failure=True)
                    guest.shutdown()
                require(digest(disk) == modified, f"guest wrote to {disk}")
                require(digest(source) == original, f"source changed: {source}")
            log = directory / "serial.log"
            events = verify(log, case, expected)
            results.append(dict(arch=arch, case=case, expected=expected, events=events,
                                original_sha256=original, modified_sha256=modified,
                                serial=str(log.relative_to(output)), serial_sha256=digest(log)))
            print(arch, expected, log, flush=True)
    (output / "results.json").write_text(json.dumps(results, indent=2) + "\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", type=Path, default=IMAGE)
    parser.add_argument("--output", type=Path, help="new directory for boot evidence")
    parser.add_argument("--arena", action="store_true",
                        help="test a supported 4 GiB device with only 2 GiB of guest RAM")
    parser.add_argument("--arch", help="boot only this ISA after validating the shared image")
    args = parser.parse_args()
    run(args.image.resolve(), args.output, arena=args.arena, arch=args.arch)
