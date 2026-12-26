"""Install the separately approved Linux resident set in an authenticated native root."""

from functools import lru_cache
import json
from pathlib import Path
import struct
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parent))
from remote import build_worker


def install(root: Path, node: int, glenda: str, arch: str = "aarch64", web_root=None, sendfile=False):
    if node == 3:
        return
    if node not in (1, 2):
        raise ValueError("persona role")
    etc = root / "etc/glenda"
    dst = root / "lib/glenda"
    dst.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(dir=root.parent) as tmp:
        out = Path(tmp)
        (etc / "worker.rx").write_bytes(b"GWN1" if web_root else b"GRX1" + build_worker(out, arch))
        # New ext4 with lost+found (11), worker (12) and the grant (13).
        policy = (etc / "fabric.bin").read_bytes() + struct.pack(
            "<8Q", 13, 1, 0, (126 if web_root else 2) << 20, 1, 1, 1, 3
        )
        (etc / "persona.map").write_bytes(policy)
        if node == 1:
            if web_root:
                from nginx import image

                keepalive = json.loads((etc / "node.json").read_bytes()).get("LinuxKeepalive") is True
                print(
                    "Alpine nginx sha256",
                    image(out, arch, web_root, sendfile, keepalive=keepalive),
                    flush=True,
                )
            else:
                (out / "grant").write_bytes(policy)
                subprocess.run(
                    [
                        "mke2fs",
                        "-q",
                        "-t",
                        "ext4",
                        "-b",
                        "4096",
                        "-O",
                        "^orphan_file,^metadata_csum_seed",
                        "disk",
                        "256M",
                    ],
                    cwd=out,
                    check=True,
                )
                info = subprocess.run(
                    ["debugfs", "-w", "-f", "-", "disk"],
                    cwd=out,
                    check=True,
                    input=b"write worker /worker\nset_inode_field /worker mode 0100755\n"
                    b"write grant /grant\nset_inode_field /grant mode 0100600\n",
                    capture_output=True,
                )
                if b"Allocated inode: 13" not in info.stdout:
                    raise ValueError("unexpected ext4 allocation")
            with (out / "disk").open("rb") as disk, (dst / "boot.pages").open("xb") as pages:
                for i in range(65536):
                    p = disk.read(4096)
                    if p != bytes(4096):
                        pages.write(struct.pack("<I", i) + p)
    (dst / "linux.pkg").write_bytes(resident_set(glenda, arch))


@lru_cache(maxsize=1)
def resident_set(glenda, arch):
    # Both nodes in one deployment use exactly the same signed index and
    # services, even if another build modifies the image output directory.
    with tempfile.TemporaryDirectory() as workspace:
        src = Path(workspace)
        subprocess.run(
            [
                glenda,
                "--offline",
                "--config",
                f"{arch}-linux",
                "image",
                "--dev-slice",
                "--image-dir",
                src,
            ],
            check=True,
        )
        bundle = bytearray(b"GLP1")
        for name in ["boot.index"] + [f"m{i:07d}.fat" for i in range(2, 26)]:
            data = (src / name).read_bytes()
            bundle += struct.pack("<I", len(data)) + data
    return bytes(bundle)


def verify(guests):
    """Require actual EL0 progress, ordered traps and both revocations."""
    import re

    owner, worker, observer = [guests.check(i) for i in (1, 2, 3)]
    success = b"REMOTE PASS atomic=2048 heap=8192 tls=2 private=1 shared=1 offset=2 process=1 tcp=duplex"
    if getattr(guests.opts, "workload", "") == "linux-nginx":
        from nginx import verify_web

        return verify_web(guests, owner, worker, observer)
    if owner.count(success) != 1 or worker.count(success) or b"GLENDA:LINUX" in observer:
        raise RuntimeError("Linux process evidence")
    if b"GLENDA:LINUX bound peer=2" not in owner:
        raise RuntimeError("missing Linux Portal binding")
    clone = re.findall(rb"GLENDA:REMOTE clone pid=1 tid=(\d+) epoch=(\d+) tls=0x2010000", owner)
    if len(clone) != 1 or int(clone[0][0]) <= 1 or not int(clone[0][1]):
        raise RuntimeError("clone identity")
    tid, epoch = clone[0]
    if re.findall(rb"GLENDA:LINUX executor epoch=(\d+)", worker) != [epoch]:
        raise RuntimeError("wrong application epoch")
    traps = re.findall(rb"GLENDA:REMOTE syscall tid=(\d+) seq=(\d+) nr=(\d+)", worker)
    if any(t != tid or int(s) != i for i, (t, s, _) in enumerate(traps, 1)):
        raise RuntimeError("stale worker continuation")
    calls = [int(n) for _, _, n in traps]
    if guests.opts.arch == "x86_64":
        initial, end, futex, sched = [186, 39, 0, 45, 44], 60, 202, 24
    else:
        initial, end, futex, sched = [178, 172, 63, 207, 206], 93, 98, 124
    if (
        calls[:5] != initial
        or calls[-1:] != [end]
        or calls.count(futex) < 3
        or set(calls[5:-1]) - {futex, sched}
    ):
        raise RuntimeError(f"missing remote calls {calls}")
    for n, log in enumerate((owner, worker), 1):
        if (
            log.count(b"GLENDA:PERSONA shared file admitted bytes=2097152") != 1
            or log.count(b"GLENDA:PERSONA shared file retired") != 1
            or f"GLENDA:LINUX retired node={n} seq={len(calls)}".encode() not in log
        ):
            raise RuntimeError(f"incomplete Linux retirement on node {n}")
    return dict(
        pid=1,
        tid=int(tid),
        epoch=int(epoch),
        syscalls=calls,
        shared_bytes=2 << 20,
        transport="Portal",
        evidence=success.decode(),
    )
