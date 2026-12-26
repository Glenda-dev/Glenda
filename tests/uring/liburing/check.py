#!/usr/bin/env python3
"""Exercise an unmodified Alpine liburing through its public API."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import subprocess as sp
import sys
import tarfile
import tempfile

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(ROOT / "tests/apps"))
from run import Guest, TARGET, TRACE, WORK, command, digest, inspect, prepare_layer, require
from console import PLATFORMS, check_fixture_fsck, clean, command_interval, spanning_trace
sys.path.insert(0, str(ROOT / "tools/selfhost"))
import packages

LOCK = json.loads((HERE / "packages.json").read_text())
APK = "liburing-2.15-r0.apk"
LIB = "/usr/lib/liburing.so.2.15"
PROBE = "/liburing-probe"
MARKER = "liburing queue NOP wrap write short read close passed"


def build(arch, inputs, stage, offline):
    """Authenticate the same APKs on every run, including offline replay."""
    repo = inputs / "main" / arch
    if not offline:
        repo.mkdir(parents=True, exist_ok=True)
    paths = []
    for name, expected in LOCK[arch].items():
        path = repo / name
        packages.acquire(inputs, path, offline)
        require(digest(path) == expected, f"wrong {arch} APK digest: {name}")
        paths.append(path)
    host = packages.native_apk(packages.DEFAULT / "packages", stage, stage, offline=True)
    mini, _ = packages.sources(arch, stage / "source", packages.DEFAULT / arch / "source")
    trust = stage / "trust"
    trust.mkdir()
    sp.run(["tar", "-xzf", mini, "-C", trust, "./etc/apk/keys"], check=True)
    packages.verify([*host, "--root", trust, "--arch", arch, "--no-network", "--no-cache",
                     "--repositories-file", "/dev/null"], paths)
    for path in paths:
        with tarfile.open(path, ignore_zeros=True) as archive:
            selected = [f for f in archive if f.name.startswith(("usr/include/", "usr/lib/liburing.so"))]
            archive.extractall(stage, members=selected, filter="data")
    sysroot = TARGET / "alpine" / arch / "probe-sysroot"
    lib = sysroot / "usr/lib"
    binary = stage / PROBE[1:]
    sp.run(["clang", f"--target={arch}-linux-musl", f"--sysroot={sysroot}", "-fuse-ld=lld",
            "-isystem", stage / "usr/include", "-std=c11", "-O2", "-Wall", "-Wextra", "-Werror",
            "-fPIE", "-pie", "-nostartfiles", "-nodefaultlibs", "-Wl,-z,now,-z,relro,-z,noexecstack",
            f"-Wl,--dynamic-linker=/lib/ld-musl-{arch}.so.1", lib / "Scrt1.o", lib / "crti.o",
            HERE / "probe.c", stage / "usr/lib/liburing.so", lib / "libc.so", lib / "crtn.o",
            "-o", binary], check=True)
    elf = sp.check_output(["llvm-readelf", "-ld", binary], text=True)
    require(f"/lib/ld-musl-{arch}.so.1" in elf and
            set(re.findall(r"Shared library: \[([^]]+)\]", elf)) ==
            {"liburing.so.2", f"libc.musl-{arch}.so.1"}, "wrong dynamic dependencies")
    return binary, repo / APK, digest(stage / LIB[1:])


def commands(arch, library):
    return [
        ("uname -m", arch),
        (f"apk verify /root/{APK}", f"/root/{APK}: OK"),
        (f"apk --no-network add /root/{APK}", None),
        ("apk info -e liburing=2.15-r0", None),
        ("sha256sum " + LIB, library + "  " + LIB),
        (PROBE + " guest", MARKER),
        ("sync", None),
    ]


def trace_check(raw, arch):
    images = list(re.finditer(rb"GLENDA:IMAGE slot=(\d+) pid=\d+ kind=0 path=/liburing-probe detail=[^\n]*\n", raw))
    require(len(images) == 1, "probe image")
    calls = []
    closed = False
    for m in TRACE.finditer(raw, images[0].end()):
        nr = int(m[2])
        fd, arg, result = (int(m[i], 16) for i in (3, 4, 5))
        if result >= 2**63:
            result -= 2**64
        if nr in (425, 426, 427):
            require(m[1] == images[0][1], "wrong probe slot")
            calls.append((nr, fd, arg, result))
        if (m[1] == images[0][1] and nr == (3 if arch == "x86_64" else 57)
                and len(calls) == 15 and fd == calls[1][3] and result == 0):
            closed = True
    # liburing 2.15 tries NO_SQARRAY first, then falls back to flags=0.
    require(len(calls) == 15 and calls[0][:2] == (425, 4) and calls[0][3] == -22
            and calls[1][:2] == (425, 4) and calls[1][3] >= 0, "queue init fallback")
    fd = calls[1][3]
    require(calls[2:] == [(427, fd, 0, -38)] + [(426, fd, 1, 1)] * 12 and closed,
            "registration, submission or close")


def check_session(arch, library, raw, inputs, rows):
    expected = commands(arch, library)
    require(len(inputs) == len(expected)+1 and len(rows) == len(expected)
            and inputs[-1]["data"] == "exit 0\n", "wrong command count or exit")
    for i, (cmd, marker) in enumerate(expected):
        text, rc = command_interval(inputs, raw, cmd)
        require(inputs[i]["data"].startswith(cmd + ";") and rc[1] == "0"
                and rows[i] == dict(command=cmd, exit=0, output=text[:rc.start(1)]), "command record")
        body = text[:rc.start()]
        if marker:
            require(body.splitlines().count(marker) == 1, "missing " + cmd)
        if cmd.startswith("apk --no-network"):
            require(body.count("Installing liburing (2.15-r0)") == 1 and "OK:" in body
                    and "ERROR:" not in body, "offline installation")
        if cmd == PROBE + " guest":
            trace_check(raw[inputs[i]["offset"]:inputs[i+1]["offset"]], arch)
    offset = inputs[-1]["offset"]
    crossing = spanning_trace(raw, offset)
    end = clean(raw[crossing.end() if crossing else offset:])
    require(end.startswith(b"exit 0\n") and end.endswith(b"GLENDA:ENVIRONMENT_REAPED\n")
            and b"GLENDA:FLUSH status=0\n" in end and raw.count(b"GLENDA:ENVIRONMENT_REAPED") == 1
            and not re.search(rb"GLENDA:(FAIL|DENIED|BLOCK_ERROR|STOP_FAILED|FLUSH status=-)", raw), "shutdown")


def run_guest(arch, folder, image, binary, apk, library):
    folder.mkdir(parents=True, exist_ok=False)
    disk = folder / "root.ext4"
    trace = folder / "trace"
    trace.write_text("all\n")
    prepare_layer(arch, disk, None, {PROBE: binary, "/root/"+APK: apk, "/etc/glenda.trace": trace})
    with Guest(arch, folder / "boot", disk, image=image) as guest:
        for cmd, marker in commands(arch, library):
            command(guest, cmd, marker)
        guest.expect("/ # ")
        guest.send("exit 0")
        guest.finish(90)
    with (folder / "fsck.log").open("wb") as log:
        sp.run(["e2fsck", "-fn", disk], stdout=log, stderr=sp.STDOUT, check=True,
               env=dict(os.environ, LC_ALL="C"))


def replay(arch, folder, image, binary, apk, library):
    disk = folder / "root.ext4"
    boot = folder / "boot"
    launch, result, inputs = (json.loads((boot / name).read_bytes())
                              for name in ("launch.json", "result.json", "input.json"))
    layer = json.loads((folder / "root.ext4.json").read_bytes())
    raw = (boot / "serial.log").read_bytes()
    require(layer["arch"] == launch["arch"] == arch and launch["uefi"] == PLATFORMS[arch][1]
            and layer["source"] == digest(TARGET / "alpine" / arch / "system.ext4")
            and layer["initial_sha256"] == launch["layer"] and result["returncode"] == 0
            and launch["image"] == digest(image / "glenda.img")
            and launch["manifest"] == digest(image / "boot.index")
            and digest(disk) == result["layer"] and result["serial"] == digest(boot / "serial.log")
            and clean(raw) == (boot / "console.log").read_bytes(), "boot or disk mismatch")
    for name, expected in ((PROBE, digest(binary)), ("/root/"+APK, digest(apk)),
                           ("/etc/glenda.trace", hashlib.sha256(b"all\n").hexdigest())):
        require(layer["files"][name]["sha256"] == expected ==
                hashlib.sha256(inspect(disk, name)).hexdigest(), f"changed {name}")
    require(hashlib.sha256(inspect(disk, LIB)).hexdigest() == library, "installed library changed")
    rows = [json.loads(line) for line in (boot / "commands.jsonl").read_bytes().splitlines()]
    check_session(arch, library, raw, inputs, rows)
    for name in ("root.ext4.fsck.log", "fsck.log"):
        check_fixture_fsck((folder / name).read_bytes(), arch)
    return dict(status="pass", arch=arch, image=launch["image"], manifest=launch["manifest"],
                base=layer["source"], initial=launch["layer"], final=result["layer"], serial=result["serial"],
                packages=LOCK[arch], binary=digest(binary), library=library, fsck=0,
                calls=dict(io_uring_setup=2, io_uring_register=1, io_uring_enter=12))


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("label", nargs="?")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--image", type=Path)
    mode.add_argument("--host", action="store_true", help="exercise the native Linux host")
    mode.add_argument("--build", action="store_true", help="verify APKs and cross-compile without booting")
    parser.add_argument("--inputs", type=Path, default=TARGET / "liburing-apk")
    parser.add_argument("--offline", action="store_true", help="use only retained APKs")
    parser.add_argument("--replay", action="store_true", help="offline replay of a retained guest run")
    parser.add_argument("--work", type=Path, default=WORK)
    parser.add_argument("--arch", nargs="+", choices=LOCK)
    args = parser.parse_args()
    if args.image:
        if not args.label or not re.fullmatch("[a-zA-Z0-9-]+", args.label):
            parser.error("guest runs require a new label, replay requires the original label")
    elif args.label or args.replay or (args.host and args.arch):
        parser.error("--host uses the native architecture, --replay and label require --image")
    results = {}
    for arch in ([platform.machine()] if args.host else args.arch or LOCK):
        require(arch in LOCK, "unsupported host")
        with tempfile.TemporaryDirectory() as tmp:
            stage = Path(tmp)
            binary, apk, library = build(arch, args.inputs.resolve(), stage, args.offline or args.replay)
            if args.image:
                folder = args.work.resolve() / args.label / arch
                image = args.image.resolve(strict=True)
                if not args.replay:
                    run_guest(arch, folder, image, binary, apk, library)
                summary = replay(arch, folder, image, binary, apk, library)
                report = folder / "report.json"
                if args.replay:
                    require(json.loads(report.read_bytes()) == summary, "report mismatch")
                else:
                    report.write_text(json.dumps(summary, indent=2)+"\n")
            else:
                if args.host:
                    loader = TARGET / "alpine" / arch / "probe-sysroot/lib" / f"ld-musl-{arch}.so.1"
                    out = sp.check_output([loader, "--library-path", stage/"usr/lib", binary, "host"],
                                          cwd=stage, text=True, timeout=30)
                    require(out.splitlines() == [MARKER], "Linux host probe")
                summary = dict(mode="host" if args.host else "build", binary=digest(binary), library=library)
            results[arch] = summary
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
