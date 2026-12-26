"""Boot a private Alpine fixture and verify pthread semantics with PCI BARs present."""
import argparse
import json
from pathlib import Path
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
sys.path.insert(0, str(HERE.parents[1] / "alpine"))
from console import Guest, TARGET, IMAGE, copy_layer, digest, require  # noqa: E402


def devices(root):
    args = []
    for slot, size in [(8, 2 << 20), (9, 256 << 20)]:
        path = root / f"bar{slot}"
        with path.open("xb") as f:
            f.truncate(size)
        args.extend([
            "-object", f"memory-backend-file,id=bar{slot},mem-path={path},size={size},share=on",
            "-device", f"ivshmem-plain,memdev=bar{slot},addr=0x{slot}",
        ])
    return args


def run(arch, image, output, grant=None, parameters=None):
    output.mkdir(mode=0o700, parents=True, exist_ok=False)
    base = TARGET / "alpine" / arch
    info = json.loads((base / "system/manifest.json").read_text())
    require(info["initial_sha256"] == digest(base / "system.ext4"), "wrong fixture")
    root = base / "probe-sysroot"
    lib = root / "usr/lib"
    initial = 0
    if grant:
        policy = grant.read_bytes()
        require(len(policy) == 192 and policy[:4] == b"GFQ1", "invalid deployment policy")
        initial = {1: 0, 2: 1024}[int.from_bytes(policy[16:24], "little")]
        (output / "grant").write_bytes(policy)
    subprocess.run([
        "clang", *(["-DFABRIC", f"-DINITIAL_COUNT={initial}"] if grant else []), f"--target={arch}-linux-musl", f"--sysroot={root}", "-fuse-ld=lld",
        "-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-fPIE", "-pie",
        "-nostartfiles", "-nodefaultlibs", "-Wl,-z,now,-z,relro,-z,noexecstack",
        f"-Wl,--dynamic-linker=/lib/ld-musl-{arch}.so.1", lib / "Scrt1.o",
        lib / "crti.o", HERE / "threads.c", lib / "libc.so", lib / "crtn.o",
        "-o", output / "threads",
    ], check=True)
    with tempfile.TemporaryDirectory(dir=output) as td:
        layer = Path(td) / "test.ext4"
        copy_layer(base / "system.ext4", layer)
        subprocess.run(["debugfs", "-w", "-f", "-", layer], cwd=output, check=True,
                       input=b"write threads /threads\nset_inode_field /threads mode 0100755\n")
        if grant:
            result = subprocess.run(["debugfs", "-w", "-f", "-", layer], cwd=output, check=True,
                       input=b"write grant /grant\nset_inode_field /grant mode 0100600\n", capture_output=True)
            inode = int.from_bytes(policy[128:136], "little")
            require(f"Allocated inode: {inode}" in result.stdout.decode().splitlines(), "wrong grant inode")
            extra = json.loads(parameters.read_text())
        else:
            extra = devices(Path(td))
        with Guest(arch, output / "run", layer, image, extra=extra) as guest:
            guest.expect("/ # ")
            if grant:
                _, denied = guest.command("/threads")
                require("PERSONA_MMAP child denied" in denied.splitlines(), "wrong process admitted")
                guest.send("exec /threads")
                guest.finish()
                text = guest.serial.decode(errors="replace").replace("\r", "")
                require(text.count("GLENDA:PERSONA shared file admitted bytes=4096")==1
                        and text.count("GLENDA:PERSONA shared file retired")==1, "file lifetime")
                require("PERSONA_MMAP checked-revoke-replay" in text.splitlines(), "file mapping")
            else:
                _, text = guest.command("/threads")
            marker = "PERSONA_THREADS workers=4 tls=5 joined=4 count=1024"
            require(marker in text.splitlines(), "pthread probe")
            if not grant:
                guest.send("exit 0")
                guest.finish()
            print(arch, marker)
        subprocess.run(["e2fsck", "-fn", layer], check=True, stdout=subprocess.DEVNULL)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=["x86_64", "aarch64", "riscv64", "loongarch64"])
    parser.add_argument("--image", type=Path, default=IMAGE)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--grant", type=Path)
    parser.add_argument("--parameters", type=Path)
    args = parser.parse_args()
    if bool(args.grant) != bool(args.parameters):
        parser.error("supply both --grant and --parameters")
    run(args.arch, args.image.resolve(), args.output.resolve(), args.grant, args.parameters)
