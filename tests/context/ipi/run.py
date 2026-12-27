"""Exercise both directions of a two-core scheduler IPI on disposable media."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess as sp
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(ROOT / "tests/boot"))
from media import check_rootless  # noqa: E402
from qemu_platform import check, firmware, PLATFORMS  # noqa: E402

MARKER = (
    "GLENDA:IPI directed=2 idle=66 user=66 pending=128 race=2 timer=2 "
    "regs=ok fp=ok tls=ok root=ok offline=denied"
)


def install(src):
    # Copy only repository source files. Never modify the product checkout.
    files = sp.check_output(
        [
            "git",
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
            "--",
            "Cargo.*",
            "Glenda.toml",
            ".cargo/config.toml",
            "boot",
            "config",
            "drivers",
            "kernel",
            "runtime",
            "tools",
            "libs",
            "interfaces",
            "services",
        ],
        cwd=ROOT,
    )
    for name in filter(None, files.decode().split("\0")):
        path = ROOT / name
        if not path.is_file() or path.suffix not in {
            ".rs",
            ".toml",
            ".lock",
            ".ld",
            ".S",
            ".idl",
            ".sha256",
            ".h",
            ".hpp",
            ".cpp",
            ".go",
            ".mod",
            ".sum",
            ".sh",
            ".py",
            ".in",
        }:
            continue
        check(path.resolve().is_relative_to(ROOT), "external source")
        target = src / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(path, target)
    smp = src / "kernel/arch/src/smp.rs"
    code = smp.read_text()
    for anchor, replacement in [
        ("mod permit;", "mod permit;\nmod probe;"),
        (
            "let temp = tables.private_root()?;",
            "probe::init(tables)?;\n    let temp = tables.private_root()?;",
        ),
        (
            "if count != layout.boot.cpus()",
            "probe::run(0,layout);\n    if count != layout.boot.cpus()",
        ),
        (
            "ACK[index].store(QUIESCENT, Ordering::Release);",
            "ACK[index].store(QUIESCENT, Ordering::Release);\n    probe::run(index,layout);",
        ),
    ]:
        check(code.count(anchor) == 1, "missing or duplicate probe hook: " + anchor)
        code = code.replace(anchor, replacement)
    smp.write_text(code)
    shutil.copyfile(HERE / "probe.rs", smp.parent / "smp/probe.rs")


def digest(path):
    with path.open("rb") as fp:
        return hashlib.file_digest(fp, "sha256").hexdigest()


def observe(arch, log):
    check_rootless(arch, 2, log)
    lines = log.read_text(errors="replace").splitlines()
    check([line for line in lines if line.startswith("GLENDA:IPI ")] == [MARKER], "IPI proof")
    check(lines.index(MARKER) < lines.index("GLENDA:SMP") < lines.index("GLENDA:PASS"), "IPI order")
    return dict(arch=arch, cpus=2, serial_sha256=digest(log), proof=MARKER)


def exercise(snapshot, arch, report, glenda):
    with tempfile.TemporaryDirectory(prefix="glenda-ipi-") as tmp:
        src = Path(tmp)
        shutil.copytree(snapshot, src, dirs_exist_ok=True)
        env = dict(os.environ, CARGO_TARGET_DIR=str(src / "target/cargo"), TMPDIR=tmp)
        if arch == "riscv64":
            genfw = ROOT / "target/host/tools/edk2/BaseTools/Source/C/bin/GenFw"
            env["GLENDA_GENFW"] = str(Path(env.get("GLENDA_GENFW", genfw)).resolve())
            check(
                os.access(env["GLENDA_GENFW"], os.X_OK),
                "prepare GenFw with sh tools/prepare-genfw.sh",
            )
        if not glenda:
            sp.run(
                [
                    "cargo",
                    "build",
                    "--offline",
                    "--locked",
                    "-p",
                    "glenda-build",
                    "--bin",
                    "glenda",
                ],
                env=env,
                cwd=src,
                check=True,
            )
            glenda = src / "target/cargo/debug/glenda"
        image = src / "target/probe"
        sp.run(
            [
                glenda.resolve(),
                "--offline",
                "--config",
                arch + "-uefi-base",
                "image",
                "--release",
                "--dev-slice",
                "--image-dir",
                image,
            ],
            cwd=src,
            env=env,
            check=True,
        )
        esp = image / "glenda.img"
        cmd = firmware(arch, esp, src, 2)
        with (report / f"{arch}.log").open("xb") as fp:
            sp.run(cmd, stdin=sp.DEVNULL, stdout=fp, stderr=sp.STDOUT, timeout=120, check=True)
        return observe(arch, report / f"{arch}.log")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--report", type=Path)
    mode.add_argument("--replay", type=Path)
    parser.add_argument("--glenda", type=Path)
    args = parser.parse_args()
    if args.report:
        args.report.mkdir(parents=True, exist_ok=False)
        with tempfile.TemporaryDirectory(prefix="glenda-ipi-snapshot-") as tmp:
            snapshot = Path(tmp)
            install(snapshot)
            rows = [exercise(snapshot, arch, args.report, args.glenda) for arch in PLATFORMS]
        (args.report / "results.json").write_text(json.dumps(rows, indent=2) + "\n")
    else:
        rows = [observe(arch, args.replay / f"{arch}.log") for arch in PLATFORMS]
        check(
            json.loads((args.replay / "results.json").read_text()) == rows, "changed logs or report"
        )
    print("bidirectional scheduler interrupts passed", *PLATFORMS)


if __name__ == "__main__":
    main()
