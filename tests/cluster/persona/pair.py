"""Verify an isolated A-to-B data-page handoff with real Linux RXE BARs."""
import argparse
import json
from pathlib import Path
import re
import struct
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
from check import TARGET, copy_layer, run

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from fabric import Deployment, APP
from rnic.fabric import Fabric


def inode_for_grant(arch, out):
    # Linux exposes the actual ext4 inode. Allocate two temporary ordinary
    # files on a separate copy in exactly the same order as check.py.
    with tempfile.TemporaryDirectory(dir=out) as td:
        layer = Path(td) / "test.ext4"
        copy_layer(TARGET / "alpine" / arch / "system.ext4", layer)
        result = subprocess.run(["debugfs", "-w", "-f", "-", layer], check=True,
                                input=b"write /dev/null /threads\nwrite /dev/null /grant\n",
                                capture_output=True)
        first, second = re.findall(rb"Allocated inode: (\d+)", result.stdout)
        if first == second:
            raise ValueError("file objects overlap")
        return int(second)


def pair(arch, deployment, out, glenda):
    work = out / arch
    work.mkdir()
    ino = inode_for_grant(arch, work)
    with deployment.app.open("r+b") as f:
        f.write(bytes([0xA5]) * 8192)
    results = []
    for node in (1, 2):
        control = work / f"controls-{node}"
        deployment.install(node, control, glenda)
        policy = control / "etc/glenda/persona.map"
        policy.write_bytes(deployment.manifest(node) + struct.pack("<8Q", ino, 1, 0, 4096, 1, 1, 1, 3))
        args = [glenda, "--offline", "--config", f"{arch}-linux", "image",
                "--dev-slice", "--persona-fabric", control]
        with (work / f"build-{node}.log").open("xb") as log:
            subprocess.run(args, stdout=log, stderr=log, check=True)
        image = TARGET / "image" / f"glenda-{arch}-alpine" / "release" / arch / "linux-fabric/dev-slice"
        parameters = work / f"qemu-{node}.json"
        parameters.write_text(json.dumps(deployment.qemu(node)))
        run(arch, image, work / f"node-{node}", policy, parameters)
        with deployment.app.open("rb") as f:
            data = f.read(8192)
        count = struct.unpack_from("<I", data)[0]
        if count != 1024 * node or data[4:4096] != bytes(4092) or data[4096:] != b"\xa5" * 4096:
            raise RuntimeError("unexpected shared bytes or adjacent page clobbered")
        results.append(dict(node=node, count=count, adjacent_untouched=True))
    (work / "results.json").write_text(json.dumps(results, indent=2) + "\n")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--arch", choices=["aarch64", "loongarch64", "x86_64", "riscv64"], required=True)
    p.add_argument("--glenda", required=True, type=Path)
    p.add_argument("--linux", required=True, type=Path, help="RNIC x86_64 Linux build directory")
    p.add_argument("--output", required=True, type=Path)
    args = p.parse_args()
    out = args.output.resolve()
    out.mkdir(parents=True, mode=0o700)
    (out / "linux").symlink_to(args.linux.resolve(), target_is_directory=True)
    subprocess.run(["bash", HERE.parent / "rnic/initrd.sh", out], check=True)
    app = out / "app"
    with app.open("xb") as f:
        f.truncate(APP)
    with Fabric(out) as peers:
        pair(args.arch, Deployment(out, peers.regions, app), out, args.glenda.resolve())


if __name__ == "__main__":
    main()
