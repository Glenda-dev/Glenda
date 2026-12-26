"""Run from the repository root with python3 tests/virtio/device/run.py."""
from pathlib import Path
import os
import subprocess
import tempfile
import sys

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "boot"))
from media import qemu_command

Path("target").mkdir(exist_ok=True)
# Keep emulated RAM separate from the persistent block image under test.
# The driver and QEMU map the same file. Give it the system temporary volume
# so that dirty RAM does not compete with the device's own writeback.
with tempfile.TemporaryDirectory(dir="target") as tmp, tempfile.TemporaryDirectory() as ramdir:
    work = Path(tmp).resolve()
    exe = work / "driver"
    subprocess.run(["c++", "-std=c++20", "-fno-exceptions", "-frtti", "-Wall", "-Wextra", "-Werror", "-O2",
                    "-Ilibs", "-Idrivers/storage/virtio-blk",
                    "drivers/storage/virtio-blk/block.cpp", "tests/virtio/device/main.cpp",
                    "-o", exe], check=True, env={**os.environ, "TMPDIR": str(work.resolve())})
    for arch, cpu, mmio, ram in [
        ("x86_64", "max", "0xe1000000", "0"),
        ("loongarch64", "la464", "0x40000000", "0x80000000"),
        ("aarch64", "cortex-a57", "0xa000000", "0x40000000"),
        ("riscv64", "rv64", "0x10001000", "0x80000000"),
    ]:
        if arch not in os.getenv("GLENDA_TEST_ARCHES", "x86_64 aarch64 riscv64").split():
            continue
        disk = work / f"{arch}.raw"
        memory = Path(ramdir).resolve() / f"{arch}.ram"
        with disk.open("xb") as f:
            f.truncate(256 << 20)
            f.seek(512)
            f.write(bytes(range(256)) * 2)
        # CPUs stay stopped. QEMU and the host driver share coherent RAM.
        mib = 544 if arch == "loongarch64" else 288
        if arch == "x86_64":
            model = "q35"
            bios = work / "blank.bin"
            bios.write_bytes(bytes(65536))
            options = ["-bios", str(bios)]
            device = "virtio-blk-pci,addr=0x4,drive=d,disable-legacy=on"
        elif arch == "loongarch64":
            model, options = "virt", []
            device = "virtio-blk-pci,addr=0x4,drive=d,disable-legacy=on"
        else:
            model = "virt"
            options = ["-global", "virtio-mmio.force-legacy=false"]
            if arch == "riscv64":
                options += ["-bios", "none"]
            device = "virtio-blk-device,bus=virtio-mmio-bus.0,drive=d"
        command = [*qemu_command(arch), "-S", "-nodefaults", "-display", "none",
                   "-machine", f"{model},memory-backend=mem", "-cpu", cpu, *options,
                   "-m", f"{mib}M", "-object",
                   f"memory-backend-file,id=mem,size={mib}M,mem-path={memory},share=on",
                   "-drive", f"file={disk},if=none,id=d,format=raw",
                   "-device", device, "-qtest", "stdio", "-qtest-log", "/dev/null"]
        print(arch, flush=True)
        with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as qemu:
            try:
                subprocess.run([exe, memory, mmio, ram, arch], cwd=work, stdin=qemu.stdout,
                               stdout=qemu.stdin, check=True, timeout=15)
            finally:
                qemu.terminate()
                qemu.wait(timeout=5)
        with disk.open("rb") as f:
            assert f.read(2048) == bytes(512) + bytes(range(256)) * 2 + bytes(1024)
            assert f.read(512) == bytes(reversed(range(256))) * 2
            f.seek(-(4 << 20), 2)
            assert f.read() == bytes(range(256)) * (1 << 14)
        print("private disk verified", flush=True)
