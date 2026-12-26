#!/usr/bin/env python3
"""Replay four full live Debian reports offline and emit an allowlisted summary."""
import argparse
from contextlib import redirect_stdout
import json
import os
from pathlib import Path
import re
import subprocess as sp
import sys

sys.dont_write_bytecode = True
import check

PINS = {
    "aarch64": "108badfac201bdfdfff74b497088867e2425772358b012abacb7c0e589e07476",
    "loongarch64": "30e406015237632a26ad81b665127fc34700ff31873873b381c4f58423750e50",
    "riscv64": "c16e10705e2571f7cbfaf55c89b46b2250767aaff99f1a7075999a67c96d04b7",
    "x86_64": "aaf8a4861b1e186b49c01ab48416f6730e3e828fd0a87751c6b8d8ea9bb34ec5",
}
KEYRING = "/usr/share/keyrings/debian-archive-keyring.gpg"


def sha(value):
    check.require(isinstance(value, str) and re.fullmatch("[0-9a-f]{64}", value), "invalid digest")
    return value


def select(rows):
    chosen = {}
    for arch, folder, pin in rows:
        check.require(arch in check.ARCH and arch not in chosen, "unknown or duplicate architecture")
        chosen[arch] = (Path(folder), sha(pin))
    check.require(chosen.keys() == check.ARCH.keys(), "expected all four architectures")
    return chosen


def verify_release(path, info, live, size):
    arch = info["arch"]
    expected = check.inrelease(arch)
    digest = check.digest(path)
    check.require(live == {"url": expected, "sha256": digest} and digest == info["release_sha256"]
                  and path.stat().st_size == size, "live and archived InRelease differ")
    signed = sp.run(["gpgv", "--keyring", KEYRING, "--status-fd", "2", "--output", "-", path],
                    capture_output=True, text=True, check=True)
    signers = re.findall(r"^\[GNUPG:\] VALIDSIG ([0-9A-F]+) ", signed.stderr, re.M)
    text = signed.stdout.splitlines()
    check.require(signers and signers == info["signers"] and "Origin: Debian" in text
                  and "Codename: " + check.codename(arch) in text, "wrong Debian signature or suite")
    check.require(("Suite: testing" if arch == "loongarch64" else "Version: " + info["version"]) in text,
                  "wrong Debian release")
    name = f"main/binary-{check.ARCH[arch][0]}/Packages.xz"
    check.require(re.search(r"^ " + sha(info["index_sha256"]) + r" +[0-9]+ " + re.escape(name) + "$",
                            signed.stdout, re.M), "wrong signed index")
    return dict(url=expected, sha256=digest, bytes=size, tls_verify_result=0, http_status=200,
                guest_sqv="pass", host_gpgv="pass", index_sha256=info["index_sha256"])


def measurements(folder, info, report):
    inputs = check.read(folder/"input.json")
    raw = (folder/"serial.log").read_bytes()
    bodies = {}
    for i, (name, cmd, pattern, _) in enumerate(check.suite(
            "A", info, report["token"], report["port"], True, False, True)):
        if name in ("glibc", "inrelease", "install"):
            interval, status = check.command_interval(inputs[i:i+2], raw, check.wrapped(cmd))
            check.require(status[1] == "0", "failed measurement")
            bodies[name] = check.result(interval[:status.start()], pattern)
    libc = re.fullmatch(r"glibc (2\.[0-9]+)", bodies["glibc"])
    tls = re.fullmatch(r"TLS 0 HTTP 200 bytes ([1-9][0-9]*)", bodies["inrelease"])
    check.require(libc and tls and info["packages"]["libc6"].startswith(libc[1] + "-"),
                  "ambiguous glibc or TLS output")
    version = info["fixture"]["version"]
    check.require("Setting up hello (" + version + ")" in bodies["install"], "unexpected APT version")
    return libc[1], int(tls[1])


def phase_summary(folder, phase, steps, data):
    # Only names produced by the trusted suite are public. Never copy command output.
    names = ["flush"] + (["startup"] if phase == "B" else []) + [step[0] for step in steps]
    check.require(data["checks"] == dict.fromkeys(names, "pass"), "incomplete checks")
    raw = (folder/phase/"serial.log").read_bytes()
    start = check.read(folder/phase/"input.json")[0]["offset"]
    prefix = raw[:start]
    missing = data["enosys"]
    check.require(all(type(n) is int and 0 <= n < 1000 for n in missing), "bad syscall number")
    return dict(passed=names, boot_issues=check.boot_issues(prefix), boot_warnings=check.boot_warnings(prefix),
                enosys=missing, serial_sha256=sha(data["serial"]), after_sha256=sha(data["after"]),
                fsck_sha256=check.digest(folder/(phase+".fsck")))


def reviewed(arch, folder, pin, disk, image, identity):
    path = folder/"report.json"
    check.require(check.digest(path) == pin, "changed private report")
    report = check.read(path)
    check.require((report["image"], report["manifest"]) == identity, "different image")
    info = check.validate(arch, disk, True)
    args = argparse.Namespace(arch=arch, image=image, disk=disk, legacy=False, shell_only=False, live=True)
    # The native replay normally prints the entire private report, including session data.
    with redirect_stdout(None):
        check.replay(args, info, folder)
    check.require(check.digest(path) == pin, "report changed during replay")
    check.verify_fs(sp.check_output(["e2fsck", "-fn", disk], stderr=sp.STDOUT,
                                    env=dict(os.environ, LC_ALL="C")))
    libc, size = measurements(folder/"A", info, report)
    release = verify_release(disk.parent/"system/InRelease", info, report["phases"]["A"]["inrelease"], size)
    phases = {}
    for phase in "AB":
        steps = check.suite(phase, info, report["token"], report["port"], True, False, True)
        phases[phase] = phase_summary(folder, phase, steps, report["phases"][phase])
    return dict(debian=info["version"], suite=check.codename(arch), debian_arch=check.ARCH[arch][0],
                glibc=libc, installed_packages=len(info["packages"]), report_sha256=pin,
                source_sha256=sha(report["source"]), initial_sha256=sha(report["initial"]),
                initial_fsck_sha256=check.digest(folder/"initial.fsck"), source_fsck="pass",
                inrelease=release, apt=dict(check="pass", install="local hello.deb", reboot="pass",
                                          audit="pass", hello_sha256=sha(info["fixture"]["sha256"])),
                phases=phases)


def summarize(image, disks, rows):
    chosen = select(rows)
    identity = check.digest(image/"glenda.img"), check.digest(image/"boot.index")
    results = {arch: reviewed(arch, *chosen[arch], disks/arch/"system.ext4", image, identity)
               for arch in sorted(chosen)}
    return dict(image_sha256=identity[0], boot_index_sha256=identity[1], results=results)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", type=Path, required=True)
    parser.add_argument("--disks", type=Path, required=True)
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--added", type=Path, help="one pinned ARCH-suffix report directory per line")
    group.add_argument("--report", action="append", nargs=3, metavar=("ARCH", "DIR", "SHA256"))
    destination = parser.add_mutually_exclusive_group()
    destination.add_argument("--output", type=Path)
    destination.add_argument("--verify", type=Path, help="compare the regenerated public file byte for byte")
    args = parser.parse_args()
    rows = args.report
    if args.added:
        rows = []
        for line in args.added.read_text().splitlines():
            arch = Path(line).name.split("-", 1)[0]
            rows.append((arch, line, PINS[arch]))
    public = json.dumps(summarize(args.image, args.disks, rows), indent=2, sort_keys=True) + "\n"
    if args.verify:
        check.require(args.verify.read_bytes() == public.encode(), "public summary changed")
        print("Verified four live Debian reports")
    elif args.output:
        args.output.write_text(public)
    else:
        sys.stdout.write(public)


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, ValueError, TypeError, KeyError, IndexError, sp.SubprocessError):
        sys.exit("Debian summary rejected private evidence")
