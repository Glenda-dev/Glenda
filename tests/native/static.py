#!/usr/bin/env python3
"""Build and replay the native static musl deployment and its negative controls."""
import argparse
import contextlib
import json
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile

from system import PLATFORMS, add_expectations, digest, inspect_log
import media
from qemu_platform import check

HERE = Path(__file__).resolve().parent
CASES = {
    "static": ("--expect", "GLENDA:STATIC TLS signal pthread ok", "--expect", "GLENDA:THREAD started"),
    "unbound": ("--unbound",),
    "bad-symbol": ("--refuse", "missing static continuation"),
    "bad-tls": ("--refuse", "invalid static TLS"),
    "pthread": ("--expect", "GLENDA:THREAD started"),
    "dynamic": ("--expect", "Glenda native musl TLS ok"),
    "misdeclared": ("--refuse", "invalid static musl layout"),
}


APPROVALS = {
    "invalid_approval": b"GLENDA:FAIL unapproved module catalog",
    "missing_approval": b"GLENDA:FAIL module manifest",
}


def reject_approval(image, report, case):
    # Modify only a disposable copy. The signed root and all slices are
    # identical to the successful deployment.
    media.TARGET = report if case == "invalid_approval" else report/case
    with tempfile.TemporaryDirectory() as temp:
        disk = Path(temp)/"invalid.img"
        shutil.copyfile(image, disk)
        index = Path(temp)/"boot.index"
        data = bytearray(media.read(disk, "Glenda/boot.index"))
        manifest = json.loads(data)
        signature = manifest.pop("approval").encode()
        if case == "missing_approval":
            data = json.dumps(manifest, separators=(",", ":")).encode()
        else:
            pos = data.index(signature)
            data[pos] = ord("b") if data[pos] == ord("a") else ord("a")
        index.write_bytes(data)
        subprocess.run(["mcopy", "-o", "-i", f"{disk}@@1048576", index, "::/Glenda/boot.index"], check=True)
        for arch in PLATFORMS:
            media.reject(arch, disk, Path(temp), "approval", APPROVALS[case])


def run(args):
    root = args.report
    root.mkdir(parents=True)
    for case, flags in CASES.items():
        directory = root/case
        directory.mkdir()
        stage = directory/"root"
        program = {"dynamic": "dynamic", "misdeclared": "dynamic", "pthread": "pthread"}.get(case, "static")
        subprocess.run([HERE.parents[1]/"tools/native/make-root.sh", args.sdk, stage, program], check=True)
        if case == "unbound":
            (stage/"etc/glenda/runtime").unlink()
        if case == "misdeclared":
            for name in ("runtime", "services"):
                shutil.copyfile(root/"static"/"root"/"etc/glenda"/name, stage/"etc/glenda"/name)
        if case == "bad-tls":
            for arch in PLATFORMS:
                path = stage/arch/"init"
                raw = bytearray(path.read_bytes())
                off, = struct.unpack_from("<Q", raw, 32)
                step, n = struct.unpack_from("<HH", raw, 54)
                tls, = [i for i in range(off, off+n*step, step) if struct.unpack_from("<I", raw, i)[0] == 7]
                struct.pack_into("<Q", raw, tls+40, (1 << 20) + 1)
                path.write_bytes(raw)
        if case == "bad-symbol":
            for arch in PLATFORMS:
                subprocess.run(["llvm-objcopy", "--redefine-sym", "__glenda_signal_start=missing_start",
                                stage/arch/"init"], check=True)
        with tempfile.TemporaryDirectory() as tmp:
            image = Path(tmp)/"media"
            with (directory/"build.log").open("wb") as log:
                subprocess.run([args.glenda, "--config", "aarch64-uefi-base", "--offline", "image",
                                "--release", "--rootfs", stage, "--image-dir", image], cwd=args.tree,
                               stdout=log, stderr=subprocess.STDOUT, check=True)
            disk = image/"glenda.img"
            subprocess.run([sys.executable, "-B", HERE/"system.py", disk, "--report", directory,
                            "--timeout", "180", *flags], check=True, stdout=sys.stderr)
            if case == "static":
                with contextlib.redirect_stdout(sys.stderr):
                    for challenge in APPROVALS:
                        reject_approval(disk, root, challenge)


def verify(root):
    kernels = set()
    runs = {}
    for case, flags in CASES.items():
        directory = root/case
        stage = directory/"root"
        kernel, = re.findall(r"4 ISA\(s\), kernel FatELF SHA-256 ([a-f0-9]{64})", (directory/"build.log").read_text())
        kernels.add(kernel)
        config = stage/"etc/glenda"
        if case in ("unbound", "dynamic", "pthread"):
            check(not (config/"runtime").exists(), case)
        else:
            check((config/"runtime").read_bytes() == b"musl-static-v1\n", case)
        if case != "dynamic":
            check((config/"services").read_bytes() == b"unix-v1\n", case)
        parser = argparse.ArgumentParser()
        add_expectations(parser)
        expected = parser.parse_args(flags)
        data = json.loads((directory/"native.json").read_bytes())
        check(data["boots"].keys() == PLATFORMS.keys(), case)
        runs[case] = data
        for arch, record in data["boots"].items():
            log = directory/f"{arch}.log"
            check(inspect_log(arch, log, expected) == record, log)
            path = stage/arch/"init"
            record["elf"] = digest(path)
            if case == "misdeclared":
                check(record["elf"] == runs["dynamic"]["boots"][arch]["elf"], path)
                continue
            if case in ("dynamic", "pthread"):
                check(record["interpreter"], arch)
                continue
            check(not (stage/arch/"lib").exists(), arch)
            symbols = subprocess.check_output(["llvm-nm", "--defined-only", "--extern-only", path]).splitlines()
            names = {symbol.split()[-1] for symbol in symbols if symbol.split()[-2] == b"T"}
            signal = b"missing_start" if case == "bad-symbol" else b"__glenda_signal_start"
            check(names == {signal, b"__glenda_thread_start"}, path)
            raw = path.read_bytes()
            check(struct.unpack_from("<HH", raw, 16) == (2, PLATFORMS[arch][0]), path)
            off, = struct.unpack_from("<Q", raw, 32)
            step, n = struct.unpack_from("<HH", raw, 54)
            segments = [struct.unpack_from("<IIQQQQQQ", raw, off + i * step) for i in range(n)]
            check(all(p[0] not in (2, 3) for p in segments), path)
            tls, = [p for p in segments if p[0] == 7]
            check(0 < tls[5] < tls[6] and tls[6] - tls[5] >= 8193, path)
            check((tls[6] > 1 << 20) == (case == "bad-tls"), path)
            record["tls"] = dict(initial=tls[5], total=tls[6], align=tls[7])
            if case == "static":
                check(not record["interpreter"] and log.read_bytes().count(b"GLENDA:STATIC TLS signal pthread ok") == 1, log)
            if case == "unbound":
                check(record["elf"] == runs["static"]["boots"][arch]["elf"], path)
    rejected = {}
    for case, expected in APPROVALS.items():
        media.TARGET = root if case == "invalid_approval" else root/case
        rejected[case] = {}
        for arch in PLATFORMS:
            log = media.log_path(arch, "reject-approval")
            media.check_rejected(log, "approval", expected)
            check(b"GLENDA:NATIVE machine=" not in log.read_bytes(), log)
            rejected[case][arch] = digest(log)
    kernel, = kernels
    return dict(kernel=kernel, cases=runs, **rejected)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path)
    parser.add_argument("--sdk", type=Path, help="build and boot before replay")
    parser.add_argument("--glenda", type=Path)
    parser.add_argument("--tree", type=Path, default=HERE.parents[1])
    options = parser.parse_args()
    options.report = options.report.resolve()
    if options.sdk:
        if not options.glenda:
            parser.error("--sdk requires --glenda")
        options.glenda = options.glenda.resolve(strict=True)
        run(options)
    print(json.dumps(verify(options.report), indent=2, sort_keys=True))
