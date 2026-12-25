#!/usr/bin/env python3
"""Launch an audited Glenda disk with a disposable Alpine volume."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess as sp
import sys
import tempfile

sys.dont_write_bytecode = True
BASE = Path(__file__).resolve().parent
if not (BASE / "qemu_platform.py").is_file():
    sys.path.insert(0, str(BASE.parents[1] / "tests/boot"))
from qemu_platform import PLATFORMS, check, devices, firmware, firmware_paths, qemu_command


def sha(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def read(path):
    return json.loads(path.read_bytes())


def summaries(base):
    main = read(base/"main-public.json")
    extra = read(base/"supplement-public.json")
    arches = main["results"].keys()
    check({"riscv64", "aarch64"} <= arches <= PLATFORMS.keys()
          and arches == extra["results"].keys(), "unexpected architecture set")
    check(main["status"] == extra["status"] == "pass"
          and main["live"] and main["same_revision"] and main["offline_signature_recheck"]
          and main["boot_count"] == 21 * len(arches) and extra["boot_count"] == 10 * len(arches)
          and extra["public_sha256"] == sha(base/"main-public.json")
          and main["image"] == extra["image"] and main["manifest"] == extra["manifest"],
          "incomplete or mismatched acceptance summaries")
    return main


def launch(arch, check_only):
    main = summaries(BASE)
    check(arch in main["results"], "architecture missing from the audited image")
    shared, root = BASE/"glenda.img", BASE/(arch + ".ext4")
    result = main["results"][arch]
    check(not shared.is_symlink() and sha(shared) == main["image"], "changed universal disk")
    check(not root.is_symlink() and sha(root) == result["root"], "changed Alpine disk")
    code, var = firmware_paths(arch)
    expected = read(BASE/"firmware.json")[arch]
    if sha(code) != expected["firmware"] or sha(var) != expected["variables"]:
        print("Local UEFI firmware differs from the audited pair.", file=sys.stderr)
    version = sp.check_output([*qemu_command(arch), "--version"], text=True).splitlines()[0]
    if version != expected["emulator"]:
        print("Local QEMU differs from the audited version.", file=sys.stderr)
    print(f"{arch} verified for Alpine {main['alpine']} with {version}", flush=True)
    if check_only:
        return 0
    with tempfile.TemporaryDirectory(prefix="glenda-") as td:
        tmp = Path(td)
        layer = tmp/"root.ext4"
        shutil.copyfile(root, layer)
        check(sha(layer) == result["root"], "bad temporary root copy")
        args = firmware(arch, shared, tmp, 1) + devices(arch, layer)
        if sys.stdin.isatty():
            args[args.index("-serial") + 1] = "stdio,signal=off"
        return sp.run(args).returncode


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=PLATFORMS)
    parser.add_argument("--check", action="store_true", help="check files without starting a VM")
    opts = parser.parse_args()
    os.umask(0o077)
    try:
        sys.exit(launch(opts.arch, opts.check))
    except (ValueError, KeyError, RuntimeError, OSError, sp.CalledProcessError) as error:
        parser.exit(1, f"Cannot launch Glenda: {error}\n")
