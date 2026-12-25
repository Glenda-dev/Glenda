"""Read back the common disk, compare base kernels and test rejection in QEMU."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess as sp
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
TARGET = ROOT / "target"
MEDIA = TARGET / "image/glenda-uefi/debug/universal"
EDK = Path(os.getenv("GLENDA_EDK2", "/usr/share/edk2"))
X86_HOST = TARGET / "x86-host/usr"
PLATFORMS = {
    "x86_64": (62, "BOOTX64.EFI", "OVMF_CODE.4m.fd", "OVMF_VARS.4m.fd"),
    "aarch64": (183, "BOOTAA64.EFI", "QEMU_EFI.fd", "QEMU_VARS.fd"),
    "riscv64": (243, "BOOTRISCV64.EFI", "RISCV_VIRT_CODE.fd", "RISCV_VIRT_VARS.fd"),
}


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


def read(disk, name):
    return sp.check_output(["mcopy", "-i", f"{disk}@@1048576", f"::/{name}", "-"])


def media_arches(image):
    """Require the complete legacy pair, with an optional third AMD64 slice."""
    slices = json.loads((image / "slices.json").read_bytes())
    check(isinstance(slices, dict) and {"aarch64", "riscv64"} <= slices.keys() <= PLATFORMS.keys(),
          "expected ARM64 and RV64, optionally with AMD64")
    if "GLENDA_TEST_ARCHES" in os.environ:
        requested = os.environ["GLENDA_TEST_ARCHES"].split()
        check(len(requested) == len(slices) and set(requested) == slices.keys(),
              "image does not match the requested architecture set")
    arches = sorted(slices, key=lambda arch: PLATFORMS[arch][0])
    disk = image / "glenda.img"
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
    return arches


def inspect():
    arches = media_arches(MEDIA)
    disk = MEDIA / "glenda.img"
    table = json.loads(sp.check_output(["sfdisk", "-J", disk]))["partitiontable"]
    part, = table["partitions"]
    check(table["label"] == "gpt" and part["start"] == 2048 and
          part["type"].upper() == "C12A7328-F81F-11D2-BA4B-00A0C93EC93B", "ESP geometry")
    manifest = json.loads(read(disk, "Glenda/boot.index"))
    for arch in arches:
        loader = PLATFORMS[arch][1]
        check(read(disk, "EFI/BOOT/" + loader) == (MEDIA / loader).read_bytes(), loader)
        def kernel(suffix):
            return (TARGET / f"bin/glenda-{arch}-uefi{suffix}/debug/{arch}/system/kernel.elf").read_bytes()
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
            check(elf == (TARGET / f"bin/glenda-{arch}-uefi/debug/{arch}" / expected).read_bytes(),
                  f"{expected} ELF mismatch")
        check(end == len(data), "trailing bytes")
    print("GPT, ESP, firmware, FatELF, module identities and unchanged base kernels passed")
    return disk, manifest, arches


def qemu_command(arch):
    binary = "qemu-system-" + arch
    local = X86_HOST / "bin" / binary
    if arch == "x86_64" and local.is_file():
        return [str(local), "-L", str(X86_HOST / "share/qemu")]
    return [binary]


def firmware_paths(arch):
    _, _, code, variables = PLATFORMS[arch]
    if arch == "x86_64":
        default = X86_HOST / "share/edk2" if len(qemu_command(arch)) > 1 else EDK
        fw = Path(os.getenv("GLENDA_EDK2", default)) / "x64"
        return (Path(os.getenv("GLENDA_OVMF_CODE", fw / code)),
                Path(os.getenv("GLENDA_OVMF_VARS", fw / variables)))
    return EDK / arch / code, EDK / arch / variables


def firmware(arch, disk, tmp, cpus):
    code, variables = firmware_paths(arch)
    vars_copy = tmp / f"{arch}-vars.fd"
    shutil.copyfile(variables, vars_copy)
    args = qemu_command(arch)
    if arch == "x86_64":
        check(cpus == 1, "AMD64 currently supports only the boot CPU")
        accel = os.getenv("GLENDA_X86_ACCEL", "tcg")
        check(accel in ("tcg", "kvm"), "invalid AMD64 accelerator")
        args += ["-accel", accel]
        model, cpu = "q35", "host" if accel == "kvm" else "max"
    else:
        model = "virt,acpi=off" + (",gic-version=3" if arch == "aarch64" else "")
        cpu = "rv64" if arch == "riscv64" else "cortex-a72"
    return args + ["-machine", model, "-cpu", cpu, "-nodefaults", "-display", "none",
                   "-monitor", "none", "-serial", "stdio", "-smp", str(cpus), "-m", "2048",
                   "-no-reboot", "-drive", f"if=pflash,format=raw,readonly=on,file={code}",
                   "-drive", f"if=pflash,format=raw,file={vars_copy}",
                   "-drive", f"if=none,format=raw,readonly=on,id=esp,file={disk}",
                   "-device", "virtio-blk-pci,drive=esp,disable-legacy=on,bootindex=1"]


def devices(arch, disk, netdev="user,id=net0", snapshot=False):
    """Resident device slots follow tools/xtask/src/qemu.rs."""
    pci = arch == "x86_64"
    args = [] if pci else ["-global", "virtio-mmio.force-legacy=false"]
    args += ["-object", "rng-random,id=entropy,filename=/dev/urandom", "-device",
             "virtio-rng-pci,rng=entropy,addr=0x6,disable-legacy=on" if pci else
             "virtio-rng-device,rng=entropy,bus=virtio-mmio-bus.2"]
    if netdev:
        device = ("virtio-net-pci,addr=0x5,disable-legacy=on,romfile=" if pci else
                  "virtio-net-device,bus=virtio-mmio-bus.1")
        args += ["-netdev", netdev, "-device", device + ",netdev=net0,mac=52:54:00:12:34:56"]
    if disk:
        overlay = "snapshot=on," if snapshot else ""
        device = ("virtio-blk-pci,addr=0x4,drive=root,disable-legacy=on" if pci else
                  "virtio-blk-device,bus=virtio-mmio-bus.0,drive=root")
        args += ["-drive", f"if=none,format=raw,id=root,{overlay}file={disk}",
                 "-device", device + ",serial=glenda-root"]
    return args


def log_path(arch, name):
    report = TARGET / f"reports/glenda-{arch}-uefi/debug/{arch}"
    report.mkdir(parents=True, exist_ok=True)
    return report / f"{name}.log"


def topology(disk, arches):
    """Boot the unmodified universal disk with no root data device."""
    with tempfile.TemporaryDirectory(dir=TARGET) as directory:
        for arch in arches:
            for cpus in ((1,) if arch == "x86_64" else (1, 8)):
                log = log_path(arch, f"cpus-{cpus}")
                with log.open("wb") as stream:
                    sp.run(firmware(arch, disk, Path(directory), cpus), stdin=sp.DEVNULL,
                           stdout=stream, stderr=sp.STDOUT, timeout=90, check=True)
                lines = log.read_text(errors="replace").splitlines()
                check(any(s.endswith(f" cpus={cpus}") for s in lines), f"CPU count, see {log}")
                check(("GLENDA:SMP" in lines) == (cpus > 1), f"SMP state, see {log}")
                if cpus > 1:
                    check(any(s.startswith(f"online={cpus} boot_hwid=") for s in lines),
                          f"missing CPU acknowledgements, see {log}")
                check(not any(s.startswith(("GLENDA:FAIL", "GLENDA:BLOCK_READ")) for s in lines),
                      f"unexpected failure or data disk, see {log}")
                check(lines[-4:] == ["GLENDA:USER_REPLY", "GLENDA:USER_CANCEL",
                                     "GLENDA:USER", "GLENDA:PASS"], f"missing IPC, see {log}")
                print(arch, cpus, "CPUs passed without a root disk", log)


def reject(arch, disk, tmp, label, expected):
    log = log_path(arch, f"reject-{label}")
    cmd = firmware(arch, disk, tmp, 1 if arch == "x86_64" else 4)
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
    output = log.read_bytes()
    check(expected in output and b"GLENDA:MODULE " not in output and b"GLENDA:PASS" not in output,
          f"unexpected {label} rejection ({state}), see {log}")
    check((b"GLENDA:ENTRY" in output) == (label == "approval"), f"wrong rejection stage, see {log}")
    print(arch, label, "rejected", log)


def negative(original, manifest, arches):
    with tempfile.TemporaryDirectory(dir=TARGET) as directory:
        tmp = Path(directory)
        disk = tmp / "changed.img"
        for label, name, expected in [
            ("digest", "m0000002.fat", b"boot payload SHA-256 mismatch"),
            ("approval", "boot.index", b"GLENDA:FAIL unapproved module catalog"),
        ]:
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
