#!/usr/bin/env python3
"""Launch an audited Glenda disk with a disposable Alpine volume."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import signal
import subprocess as sp
import sys
import tempfile

sys.dont_write_bytecode = True
BASE = Path(__file__).resolve().parent
if not (BASE / "qemu_platform.py").is_file():
    sys.path.insert(0, str(BASE.parents[1] / "tests/boot"))
from prepare_launch import prepare
from qemu_platform import PLATFORMS, check, devices, firmware, firmware_paths, qemu_command, terminal_serial, kernel_args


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


def launch(arch, check_only, ssh=False, ssh_command=None, shell=False, cmdline="", verbose=False, cpus=4):
    check(cpus in (1, 2, 4, 8), "invalid CPU count")
    ssh = ssh or ssh_command is not None
    check(not (check_only and ssh), "--check cannot start SSH")
    check(not (shell and ssh), "--shell cannot start SSH")
    if ssh:
        check((BASE/"ssh_session.py").is_file() and (BASE/"ssh").is_dir(),
              "this bundle was built without --ssh-mirror")
        check(ssh_command != "", "empty SSH command")
    options = kernel_args(cmdline, verbose=verbose, shell=shell or ssh)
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
    if ssh_command is None:
        print(f"{arch} verified for Alpine {main['alpine']} with {version}", flush=True,
              file=sys.stderr if ssh else sys.stdout)
    if check_only:
        return 0
    with tempfile.TemporaryDirectory(prefix="glenda-") as td:
        tmp = Path(td)
        layer = tmp/"root.ext4"
        shutil.copyfile(root, layer)
        layer.chmod(0o600)
        check(sha(layer) == result["root"], "bad temporary root copy")
        args = firmware(arch, shared, tmp, cpus) + devices(arch, layer) + options
        if ssh:
            from ssh_session import trial
            return trial(arch, BASE/"ssh", layer, args, ssh_command)
        if not shell and not any(x.startswith("init=") and x != "init=/sbin/init" for x in cmdline.split()):
            prepare(layer)
        if sys.stdin.isatty():
            args = terminal_serial(args)
        return sp.run(args).returncode


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cpus", type=int, choices=(1, 2, 4, 8), default=4,
                        help="virtual CPUs for this launch (default 4)")
    parser.add_argument("arch", choices=PLATFORMS)
    parser.add_argument("--cmdline", default="", help="additional kernel command line")
    parser.add_argument("-v", "--verbose", action="store_true", help="verbose kernel initialization")
    parser.add_argument("--check", action="store_true", help="check files without starting a VM")
    parser.add_argument("--shell", action="store_true", help="boot a diagnostic root shell without init")
    parser.add_argument("--ssh", action="store_true", help="open a private loopback SSH terminal")
    parser.add_argument("--ssh-command", help="execute one command over SSH and return its exit status")
    opts = parser.parse_args()
    os.umask(0o077)
    if not opts.check:
        def interrupted(number, frame):
            raise SystemExit(128 + number)

        for number in (signal.SIGHUP, signal.SIGTERM, signal.SIGINT):
            signal.signal(number, interrupted)
    try:
        sys.exit(launch(opts.arch, opts.check, opts.ssh, opts.ssh_command, opts.shell, opts.cmdline, opts.verbose, opts.cpus))
    except (ValueError, KeyError, RuntimeError, OSError, sp.SubprocessError) as error:
        parser.exit(1, f"Cannot launch Glenda: {error}\n")
