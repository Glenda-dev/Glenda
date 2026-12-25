"""Verify and boot the signed go-receive ESP sequentially on all three ISAs."""
import argparse
import hashlib
import json
from pathlib import Path
import struct
import subprocess
import tempfile
import time

from media import PLATFORMS, TARGET, check, firmware, media_arches, read

MARKERS = (
    "GLENDA:GO_RUNTIME_CHECK", "GLENDA:APPROVED",
    "GLENDA:GO_IMMEDIATE result=42", "GLENDA:GO_SUSPEND frames=2 unload=busy",
    "GLENDA:GO_RESUSPEND roots=1", "GLENDA:GO_RETURN result=42 release=1",
    "GLENDA:GO_DRAIN", "GLENDA:MODULE go-receive", "GLENDA:UNLOAD go-receive",
    "GLENDA:USER_REPLY", "GLENDA:USER_CANCEL", "GLENDA:USER", "GLENDA:PASS",
)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def inspect(target):
    image = target / "image/glenda-go-diagnostic/debug/universal"
    disk = image / "glenda.img"
    arches = media_arches(image)
    check(set(arches) == set(PLATFORMS), "expected three diagnostic slices")
    slices = json.loads((image / "slices.json").read_bytes())
    raw = read(disk, "Glenda/boot.index")
    catalog = json.loads(raw)
    check("bindings" not in catalog and len(catalog["modules"]) == 1, "diagnostic catalog")
    module, = catalog["modules"]
    fat = read(disk, "Glenda/m0000002.fat")
    check(module == dict(id=2, name="go-receive", mode="kernel", file="m0000002.fat",
                         sha256=digest(fat)), "diagnostic identity")
    check(catalog["kernel"] == "kernel.fatelf" and
          catalog["sha256"] == digest(read(disk, "Glenda/kernel.fatelf")), "kernel identity")
    check(struct.unpack_from("<IHBB", fat) == (0x1F0E70FA, 1, len(arches), 0), "FatELF header")
    end = 8 + 24 * len(arches)
    for i, arch in enumerate(arches):
        machine, abi, version, size, order, zero, offset, length = struct.unpack_from(
            "<HBBBBHQQ", fat, 8 + 24 * i)
        check((machine, abi, version, size, order, zero) == (PLATFORMS[arch][0], 0, 0, 2, 1, 0)
              and end <= offset and offset % 4096 == 0 and length > 64, "module slice")
        end = offset + length
        source = target / "go-diagnostic" / arch
        code = (source / "module.elf").read_bytes()
        check(fat[offset:end] == code and len(code) == length, "module ELF differs from build")
        kernel = target / f"bin/glenda-{arch}-uefi-base/debug/{arch}/system/kernel.elf"
        check(slices[arch]["kernel_sha256"] == digest(kernel.read_bytes()), "base kernel changed")
        slices[arch].update(module_sha256=digest(code), metadata_sha256=digest(
            (source / "module.meta").read_bytes()))
    check(end == len(fat), "module trailer")
    return disk, dict(esp_sha256=digest(disk.read_bytes()), index_sha256=digest(raw),
                      module_sha256=digest(fat), slices=slices)


def verify(serial):
    lines = serial.decode(errors="replace").splitlines()
    check(not any(line.startswith(("GLENDA:FAIL", "GLENDA:FAULT", "GLENDA:EXCEPTION",
                                   "GLENDA:RESIDENT")) for line in lines), "diagnostic fault")
    check(any(line.endswith(" cpus=1") for line in lines), "wrong CPU count")
    seen = [line for line in lines if line in MARKERS or
            line.startswith(("GLENDA:GO_IMMEDIATE", "GLENDA:GO_SUSPEND", "GLENDA:GO_RESUSPEND",
                             "GLENDA:GO_RETURN", "GLENDA:GO_DRAIN", "GLENDA:MODULE ", "GLENDA:UNLOAD "))]
    check(tuple(seen) == MARKERS, "missing, duplicate or out-of-order runtime evidence")


def review(directory, evidence):
    report = json.loads((directory / "diagnostic.json").read_bytes())
    check(set(report) == set(evidence) | {"boots", "markers"} and
          all(report[k] == v for k, v in evidence.items()), "different diagnostic image")
    check(tuple(report["markers"]) == MARKERS and set(report["boots"]) == set(PLATFORMS),
          "incomplete diagnostic matrix")
    for arch, result in report["boots"].items():
        serial = (directory / f"{arch}.log").read_bytes()
        check(result["serial_sha256"] == digest(serial) and result["cpus"] == 1
              and result["memory_mib"] == 2048, f"changed diagnostic evidence for {arch}")
        verify(serial)
    print("Verified three diagnostic transcripts against the build and ESP")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--target", type=Path, default=TARGET, help="isolated build target directory")
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--output", type=Path, help="run and create a new evidence directory")
    action.add_argument("--review", type=Path, help="verify an existing evidence directory offline")
    args = parser.parse_args()
    disk, evidence = inspect(args.target.resolve())
    print("Inspected three diagnostic slices", evidence["esp_sha256"], flush=True)
    if args.review:
        review(args.review, evidence)
        return
    if not args.output:
        return
    args.output.mkdir(parents=True, exist_ok=False)
    results = {}
    for arch in ("aarch64", "riscv64", "x86_64"):
        with tempfile.TemporaryDirectory(dir=args.output) as tmp:
            cmd = firmware(arch, disk, Path(tmp), 1)
            while True:
                memory = Path("/proc/meminfo").read_text().split("MemAvailable:")[1].split()
                if memory[1] == "kB" and int(memory[0]) >= 5 * 1024 * 1024:
                    break
                time.sleep(15)
            log = args.output / f"{arch}.log"
            print("Booting", arch, flush=True)
            with log.open("xb") as stream:
                subprocess.run(cmd, stdin=subprocess.DEVNULL, stdout=stream,
                               stderr=subprocess.STDOUT, timeout=180, check=True)
            serial = log.read_bytes()
            verify(serial)
            check(digest(disk.read_bytes()) == evidence["esp_sha256"], "changed ESP")
            results[arch] = dict(serial_sha256=digest(serial), cpus=1, memory_mib=2048,
                                 machine=cmd[cmd.index("-machine")+1], cpu=cmd[cmd.index("-cpu")+1])
            print(arch, "receive, suspend, resume, drain and unload verified", flush=True)
    report = dict(evidence, boots=results, markers=MARKERS)
    (args.output / "diagnostic.json").write_text(json.dumps(report, indent=2) + "\n")
    review(args.output, evidence)


if __name__ == "__main__":
    main()
