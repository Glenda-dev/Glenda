"""Run from the repository root with python3 tests/virtio/device/run.py."""
from pathlib import Path
import os
import subprocess
import tempfile

Path("target").mkdir(exist_ok=True)
with tempfile.TemporaryDirectory(dir="target") as tmp:
    work = Path(tmp)
    exe = work / "driver"
    subprocess.run(["c++", "-std=c++20", "-fno-exceptions", "-frtti", "-Wall", "-Wextra", "-Werror", "-O2",
                    "-Ilibs", "-Idrivers/storage/virtio-blk",
                    "drivers/storage/virtio-blk/block.cpp", "tests/virtio/device/main.cpp",
                    "-o", exe], check=True, env={**os.environ, "TMPDIR": str(work.resolve())})
    for arch, cpu, mmio, ram in [
        ("aarch64", "cortex-a57", "0xa000000", "0x40000000"),
        ("riscv64", "rv64", "0x10001000", "0x80000000"),
    ]:
        if arch not in os.getenv("GLENDA_TEST_ARCHES", "aarch64 riscv64").split():
            continue
        disk = work / f"{arch}.raw"
        memory = work / f"{arch}.ram"
        with disk.open("xb") as f:
            f.truncate(256 << 20)
            f.seek(512)
            f.write(bytes(range(256)) * 2)
        # CPUs stay stopped. QEMU and the host driver share coherent RAM.
        command = [f"qemu-system-{arch}", "-S", "-nodefaults", "-display", "none",
                   "-machine", "virt,memory-backend=mem", "-cpu", cpu, *(["-bios", "none"] if arch == "riscv64" else []),
                   "-m", "288M", "-object",
                   f"memory-backend-file,id=mem,size=288M,mem-path={memory},share=on",
                   "-global", "virtio-mmio.force-legacy=false",
                   "-drive", f"file={disk},if=none,id=d,format=raw",
                   "-device", "virtio-blk-device,bus=virtio-mmio-bus.0,drive=d",
                   "-qtest", "stdio", "-qtest-log", "/dev/null"]
        print(arch, flush=True)
        with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as qemu:
            try:
                subprocess.run([exe, memory, mmio, ram], stdin=qemu.stdout,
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
