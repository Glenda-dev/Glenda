#!/usr/bin/env python3
"""Run a Linux 6.12 ARM64 Image through kernel_init, without disks or a network."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools/selfhost"))
import linux_product as product

STAGES = ("start_kernel", "rest_init", "kernel_init")


def addresses(symbols):
    entries = {}
    for name in STAGES:
        matches = re.findall(r"^([0-9a-f]{16}) [tT] " + name + "$", symbols, re.M)
        product.check(len(matches) == 1, "missing or duplicate Linux function " + name)
        entries[name] = int(matches[0], 16)
    product.check(len(set(entries.values())) == len(STAGES)
                  and all(pc > 0 and pc % 4 == 0 for pc in entries.values()), "invalid function locations")
    return entries


def check_trace(raw, entries):
    observed = [line for line in raw.splitlines() if line.startswith(b"LINUX_STEP ")]
    expected = [f"LINUX_STEP {name} {entries[name]:#x}".encode() for name in STAGES]
    product.check(observed == expected, "Linux failed to reach expected initialization PCs")
    return [line.decode() for line in observed]


def inputs(root, anchor):
    record = product.verify(root, "arm64")
    sums = product.checksums(record)
    product.check(hashlib.sha256(sums).hexdigest() == anchor and (root/"SHA256SUMS").read_bytes() == sums,
                  "untrusted Linux checksum list")
    product.check("# CONFIG_RANDOMIZE_BASE is not set" in (root/".config").read_text().splitlines(),
                  "this diagnostic requires fixed Linux virtual addresses")
    return record


def smoke(root, anchor, output):
    record = inputs(root, anchor)
    output.mkdir(parents=True, mode=0o700, exist_ok=False)
    syms = sp.check_output(["nm", "-n", root/"vmlinux"], text=True)
    entries = addresses(syms)
    env = dict(os.environ, LC_ALL="C", DEBUGINFOD_URLS="")
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
        endpoint = Path(tmp)/"qemu.sock"
        # A separate direct boot of Linux, after the Glenda build has stopped.
        args = ["qemu-system-aarch64", "-nodefaults", "-machine", "virt,gic-version=3",
                "-cpu", "cortex-a72", "-smp", "1", "-m", "512", "-accel", "tcg",
                "-display", "none", "-serial", "none", "-monitor", "none", "-nic", "none",
                "-no-reboot", "-S", "-chardev", f"socket,id=debug,path={endpoint},server=on,wait=off",
                "-gdb", "chardev:debug", "-kernel", root/product.TARGETS["arm64"][1]]
        with (output/"qemu.log").open("xb") as log, sp.Popen(
                args, stdin=sp.DEVNULL, stdout=log, stderr=sp.STDOUT, env=env) as qemu:
            try:
                end = time.monotonic()+20
                while not endpoint.is_socket():
                    product.check(qemu.poll() is None and time.monotonic() < end, "GDB socket unavailable")
                    time.sleep(.05)
                cmd = ["gdb", "-nx", "--batch", "-iex", "set auto-load off", "-iex",
                       "set debuginfod enabled off", "-ex", "set architecture aarch64",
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
    record["mode"] = "direct-arm64-tcg-no-userspace"
    product.check(inputs(root, anchor)["sha256"] == record["sha256"], "kernel changed during boot")
    (output/"entry.json").write_text(json.dumps(record, indent=2)+"\n")
    return record


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="directory with Image, vmlinux and configuration")
    parser.add_argument("--sha256", required=True, help="trusted SHA-256 of the guest SHA256SUMS")
    parser.add_argument("--output", type=Path, required=True)
    opts = parser.parse_args()
    print(*smoke(opts.directory.resolve(), opts.sha256, opts.output)["stages"], sep="\n")
