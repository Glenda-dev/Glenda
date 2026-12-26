#!/usr/bin/env python3
"""Run a Linux 6.12 kernel through kernel_init, without disks or a network.

--arch selects the kernel build ARCH (arm64, riscv, loongarch or x86_64). For x86_64
the shared qemu_platform helper honors GLENDA_X86_HOST, defaulting to
target/x86-host/usr when available. Its share/qemu must include SeaBIOS
and the Linux boot ROM. RV64 requires QEMU's default OpenSBI firmware.
These are standalone Linux boots, independent of Glenda's UEFI boot.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools/selfhost"))
import linux_product as product
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "boot"))
from qemu_platform import drive_name, firmware_paths, qemu_command

# QEMU target, machine, CPU, GDB architecture, instruction alignment.
PLATFORMS = {
    "loongarch": ("loongarch64", "virt,acpi=on", "la464", "Loongarch64", 4),
    "arm64": ("aarch64", "virt,gic-version=3", "cortex-a72", "aarch64", 4),
    "riscv": ("riscv64", "virt", "rv64", "riscv:rv64", 2),
    "x86_64": ("x86_64", "pc", "max", "i386:x86-64", 1),
}

STAGES = ("start_kernel", "rest_init", "kernel_init")


def addresses(symbols, arch="arm64"):
    entries = {}
    for name in STAGES:
        matches = re.findall(r"^([0-9a-f]{16}) [tT] " + name + "$", symbols, re.M)
        product.check(len(matches) == 1, "missing or duplicate Linux function " + name)
        entries[name] = int(matches[0], 16)
    product.check(len(set(entries.values())) == len(STAGES)
                  and all(pc > 0 and pc % PLATFORMS[arch][4] == 0 for pc in entries.values()), "invalid function locations")
    return entries


def check_trace(raw, entries):
    observed = [line for line in raw.splitlines() if line.startswith(b"LINUX_STEP ")]
    expected = [f"LINUX_STEP {name} {entries[name]:#x}".encode() for name in STAGES]
    product.check(observed == expected, "Linux failed to reach expected initialization PCs")
    return [line.decode() for line in observed]


def inputs(root, anchor, arch="arm64"):
    record = product.verify(root, arch)
    sums = product.checksums(record)
    product.check(hashlib.sha256(sums).hexdigest() == anchor and (root/"SHA256SUMS").read_bytes() == sums,
                  "untrusted Linux checksum list")
    config = (root/".config").read_text().splitlines()
    # Non-relocatable x86 and LoongArch tinyconfig hides the RANDOMIZE_BASE option.
    fixed = "# CONFIG_RANDOMIZE_BASE is not set" in config or (
        arch in ("x86_64", "loongarch") and "# CONFIG_RELOCATABLE is not set" in config)
    product.check(fixed and "CONFIG_RANDOMIZE_BASE=y" not in config,
                  "this diagnostic requires fixed Linux virtual addresses")
    return record


def command(root, arch, endpoint):
    target, machine, cpu, _, _ = PLATFORMS[arch]
    args = qemu_command(target)
    if arch == "loongarch":
        # QEMU exposes -kernel to EDK2 over fw_cfg. No ESP or guest disk.
        code, variables = firmware_paths(target)
        scratch = endpoint.parent/"linux-vars.fd"
        shutil.copyfile(variables, scratch)
        args += ["-drive", "if=pflash,format=raw,readonly=on,file="+drive_name(code),
                 "-drive", "if=pflash,format=raw,file="+drive_name(scratch)]
    elif arch == "riscv":
        args += ["-bios", "default"]  # OpenSBI enters Linux in S-mode.
    return args + [
        "-nodefaults", "-machine", machine, "-cpu", cpu, "-smp", "1", "-m", "512", "-accel", "tcg",
        "-display", "none", "-serial", "none", "-monitor", "none", "-nic", "none",
        "-no-reboot", "-S", "-chardev", f"socket,id=debug,path={endpoint},server=on,wait=off",
        "-gdb", "chardev:debug", "-kernel", root/product.TARGETS[arch][1],
    ]


def symbols(root, arch):
    nm = "loongarch64-linux-gnu-nm" if arch == "loongarch" else "nm"
    return sp.check_output([nm, "-n", root/"vmlinux"], text=True, stderr=sp.PIPE,
                           env=dict(os.environ, LC_ALL="C"))


def smoke(root, anchor, output, arch="arm64"):
    record = inputs(root, anchor, arch)
    output.mkdir(parents=True, mode=0o700, exist_ok=False)
    syms = symbols(root, arch)
    entries = addresses(syms, arch)
    env = dict(os.environ, LC_ALL="C", DEBUGINFOD_URLS="")
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
        endpoint = Path(tmp)/"qemu.sock"
        # A separate direct boot of Linux, after the Glenda build has stopped.
        args = command(root, arch, endpoint)
        with (output/"qemu.log").open("xb") as log, sp.Popen(
                args, stdin=sp.DEVNULL, stdout=log, stderr=sp.STDOUT, env=env) as qemu:
            try:
                end = time.monotonic()+20
                while not endpoint.is_socket():
                    product.check(qemu.poll() is None and time.monotonic() < end, "GDB socket unavailable")
                    time.sleep(.05)
                debugger = "loongarch64-linux-gnu-gdb" if arch == "loongarch" else "gdb"
                cmd = [debugger, "-nx", "--batch", "-iex", "set auto-load off", "-iex",
                       "set debuginfod enabled off", "-ex", f"set architecture {PLATFORMS[arch][3]}",
                       "-ex", f"target remote {endpoint}"]
                for name, pc in entries.items():
                    cmd += ["-ex", f"hbreak *{pc:#x}", "-ex", "continue",
                            "-ex", f'printf "LINUX_STEP {name} %#lx\\n", $pc',
                            "-ex", "delete breakpoints"]
                with (output/"gdb.log").open("xb") as log:
                    sp.run(cmd + ["-ex", "disconnect"], env=env, stdin=sp.DEVNULL, stdout=log,
                           stderr=sp.STDOUT, timeout=90, check=True)
            finally:
                if qemu.poll() is None:
                    qemu.kill()
    trace = (output/"gdb.log").read_bytes()
    record["stages"] = check_trace(trace, entries)
    record["trace_sha256"] = hashlib.sha256(trace).hexdigest()
    record["checksums_sha256"] = anchor
    record["mode"] = f"direct-{arch}-tcg-no-userspace"
    product.check(inputs(root, anchor, arch)["sha256"] == record["sha256"], "kernel changed during boot")
    (output/"entry.json").write_text(json.dumps(record, indent=2)+"\n")
    return record


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="export with Image, vmlinux.efi or bzImage, vmlinux and configuration")
    parser.add_argument("--sha256", required=True, help="trusted SHA-256 of the guest SHA256SUMS")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--arch", choices=PLATFORMS, default="arm64")
    opts = parser.parse_args()
    print(*smoke(opts.directory.resolve(), opts.sha256, opts.output, opts.arch)["stages"], sep="\n")
