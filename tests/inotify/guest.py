#!/usr/bin/env python3
"""Run or replay the dynamic musl inotify probe on one private layer at a time."""

import argparse
import json
from pathlib import Path
import subprocess as sp
import sys
import tempfile

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
sys.path.insert(0, str(HERE.parent / "alpine"))
from console import (Guest, IMAGE, TARGET, check_fixture_fsck, command_interval,
                     copy_layer, digest, require)


def read(path):
    return json.loads(path.read_bytes())


def build(arch, base, output):
    root = base / "probe-sysroot"
    lib = root / "usr/lib"
    sp.run([
        "clang", f"--target={arch}-linux-musl", f"--sysroot={root}", "-fuse-ld=lld",
        "-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-fPIE", "-pie",
        "-nostartfiles", "-nodefaultlibs", "-Wl,-z,now,-z,relro,-z,noexecstack",
        f"-Wl,--dynamic-linker=/lib/ld-musl-{arch}.so.1", lib / "Scrt1.o",
        lib / "crti.o", HERE / "probe.c", lib / "libc.so", lib / "crtn.o",
        "-o", output / "probe",
    ], check=True)
    audit = sp.check_output(["llvm-readelf", "-hld", output / "probe"], text=True)
    require("DYN" in audit and "PIE" in audit and audit.count("(NEEDED)") == 1
            and f"/lib/ld-musl-{arch}.so.1" in audit, "expected dynamic musl PIE")

def verify(arch, output, image, base):
    run = output / "run"
    info = read(output / "probe.json")
    launch, result = read(run / "launch.json"), read(run / "result.json")
    inputs = read(run / "input.json")
    raw = (run / "serial.log").read_bytes()
    require(info["arch"] == launch["arch"] == arch and info["base"] == digest(base / "system.ext4")
            and info["source"] == digest(HERE / "probe.c") and info["probe"] == digest(output / "probe")
            and launch["image"] == digest(image / "glenda.img")
            and launch["manifest"] == digest(image / "boot.index") and info["before"] == launch["layer"]
            and result["serial"] == digest(run / "serial.log") and result["returncode"] == 0
            and info["after"] == result["layer"], "changed probe, fixture or boot identity")
    require(raw.count(b"GLENDA:JOURNAL status=0") == raw.count(b"GLENDA:MOUNT root=2") == 1
            and f"kind=2 path=/lib/ld-musl-{arch}.so.1 ".encode() in raw, "wrong guest root")
    require(len(inputs) == 2 and inputs[1]["data"] == "exit 0\n", "unexpected input")
    text, rc = command_interval(inputs, raw, "/vmprobe")
    require(text[:rc.start()].splitlines().count("PASS inotify delayed unlink last close") == 1,
            "missing delayed unlink check")
    marker = "PASS inotify directory reload select poll epoll"
    require(rc[1] == "0" and text[:rc.start()].splitlines().count(marker) == 1,
            "missing successful probe exit")
    tail = raw[inputs[1]["offset"]:]
    require(b"GLENDA:FLUSH status=0" in tail and b"GLENDA:ENVIRONMENT_REAPED" in tail
            and not any(x in raw for x in (b"GLENDA:FAIL", b"GLENDA:FAULT", b"GLENDA:BLOCK_ERROR",
                                         b"GLENDA:FLUSH status=-")), "guest or shutdown error")
    check_fixture_fsck((output / "fsck.log").read_bytes(), arch)
    print(arch, marker, flush=True)


def run(arch, output, image, replay):
    base = TARGET / "alpine" / arch
    info = read(base / "system/manifest.json")
    require(info["initial_sha256"] == digest(base / "system.ext4"), "wrong fixture")
    if replay:
        with tempfile.TemporaryDirectory() as tmp:
            build(arch, base, Path(tmp))
            require(digest(Path(tmp) / "probe") == digest(output / "probe"), "probe rebuild mismatch")
    else:
        output.mkdir(mode=0o700, parents=True, exist_ok=False)
        build(arch, base, output)
        with tempfile.TemporaryDirectory() as tmp:
            layer = Path(tmp) / "probe.ext4"
            copy_layer(base / "system.ext4", layer)
            sp.run(["debugfs", "-w", "-f", "-", layer], cwd=output, check=True,
                   input=b"write probe /vmprobe\nset_inode_field /vmprobe mode 0100755\n")
            binary = (output / "probe").read_bytes()
            require(sp.check_output(["debugfs", "-R", "cat /vmprobe", layer]) == binary, "probe injection")
            before = digest(layer)
            with Guest(arch, output / "run", layer, image) as guest:
                guest.expect("/ # ", 240)
                status, text = guest.command("/vmprobe", timeout=120, status=None)
                if status:
                    print(text[-1024:], flush=True)
                guest.send("exit 0")
                guest.finish(180)
            with (output / "fsck.log").open("wb") as log:
                sp.run(["e2fsck", "-fn", layer], check=True, stdout=log, stderr=sp.STDOUT)
            require(sp.check_output(["debugfs", "-R", "cat /vmprobe", layer]) == binary, "probe changed")
            report = dict(arch=arch, base=info["initial_sha256"], before=before, after=digest(layer),
                          source=digest(HERE / "probe.c"), probe=digest(output / "probe"))
            (output / "probe.json").write_text(json.dumps(report, indent=2)+"\n")
    verify(arch, output, image, base)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--image", type=Path, default=IMAGE)
    parser.add_argument("--output", type=Path, default=TARGET / "inotify")
    parser.add_argument("--replay", action="store_true")
    parser.add_argument("arches", nargs="+", choices=("aarch64", "riscv64", "x86_64", "loongarch64"))
    args = parser.parse_args()
    for arch in args.arches:
        run(arch, args.output.resolve() / arch, args.image.resolve(), args.replay)
