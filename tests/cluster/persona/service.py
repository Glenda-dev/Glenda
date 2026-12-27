"""Exercise a live Linux FD and a relayed C stream across A's volume handoff."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import select
import shutil
import time
import socket
import struct
import subprocess
import sys
import tempfile

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import run
from rxe import IsolatedRC
from persona.control import resident_set
from persona.keeper_evidence import verify

HERE = Path(__file__).resolve().parent


def install(
    root,
    glenda,
    arch,
    node,
    worker,
    nginx=None,
    sendfile=False,
    remote_aio=False,
    blocked=False,
    wait_owner=False,
    http_wire=False,
    direct=False,
):
    worker = worker and not remote_aio
    dst = root / "lib/glenda"
    dst.mkdir(exist_ok=True, parents=True)
    etc = root / "etc/glenda"
    with tempfile.TemporaryDirectory(dir=root.parent) as tmp:
        out = Path(tmp)
        populate = []
        if nginx and node == 2:
            from nginx import server_files

            files = server_files(
                out, arch, nginx, sendfile, True, keeper=True, wire=http_wire, direct=direct
            )
            populate = ["-d", files]
        subprocess.run(
            [
                "clang",
                "--target=" + arch + "-linux-gnu",
                "-static",
                "-nostdlib",
                "-ffreestanding",
                "-fno-stack-protector",
                "-fno-pie",
                "-fuse-ld=lld",
                "-Oz" if nginx else "-Os",
                *(["-DDIRECT"] if direct else []),
                *(["-DHTTP_WIRE"] if http_wire else []),
                *(["-DKEEPER_HTTP"] if nginx else []),
                *(["-DWAIT_OWNER", "-Wl,--defsym=LOCAL_PID1=1"] if wait_owner else []),
                *(["-DBLOCKED"] if blocked else []),
                *(["-DREMOTE_AIO"] if remote_aio else []),
                *(["-DWORKER"] if worker else []),
                *(["-mno-outline-atomics"] if arch == "aarch64" else []),
                f"-Wl,-T,{HERE}/remote.ld,-z,max-page-size=4096",
                "-o",
                "worker",
                HERE / "keeper.c",
            ],
            cwd=out,
            check=True,
        )
        (etc / "persona.map").write_bytes(
            (etc / "fabric.bin").read_bytes()
            + struct.pack(
                "<8Q",
                14 if worker else 0xFFFFFFFF,
                1,
                0,
                (126 if remote_aio else 2) << 20,
                1,
                1,
                1,
                3,
            )
        )
        if worker:
            image = (out / "worker").read_bytes()
            kind, flags, offset, va, _, size, mem = struct.unpack_from("<II5Q", image, 64)
            if (kind, flags, offset, va) != (1, 5, 0, 0x410000) or size != mem or size > 4096:
                raise ValueError("unexpected child text")
            text = image[:size].ljust(4096, b"\0")
            (out / "grant").write_bytes((etc / "persona.map").read_bytes())
        (out / "handoff").write_bytes(b"K" * 4096)
        if wait_owner:
            (out / "cold").write_bytes(b"M" * 20480)
        subprocess.run(
            [
                "mke2fs",
                "-q",
                "-F",
                "-t",
                "ext4",
                "-b",
                "4096",
                "-O",
                "^orphan_file,^metadata_csum_seed",
                *populate,
                "disk",
                "256M",
            ],
            cwd=out,
            check=True,
        )
        subprocess.run(
            ["debugfs", "-w", "-f", "-", "disk"],
            cwd=out,
            check=True,
            input=b"write worker /worker\nset_inode_field /worker mode 0100755\nwrite handoff /handoff\nset_inode_field /handoff mode 0100600\n"
            + (b"write cold /input\nset_inode_field /input mode 0100600\n" if wait_owner else b"")
            + (b"write grant /grant\nset_inode_field /grant mode 0100600\n" if worker else b""),
            capture_output=True,
        )
        block = int(subprocess.check_output(["debugfs", "-R", "blocks /handoff", "disk"], cwd=out))
        payload = struct.pack("<I", block)
        code = (
            (b"GKA1" + text if node == 1 else b"GKB1" + payload + text)
            if worker
            else b"GKP1" + payload
        )
        if remote_aio:
            code = b"GHA1" if node == 1 else b"GHB1" + payload
        if blocked:
            code = b"GWA1" if node == 1 else b"GWB1" + payload
        if wait_owner:
            blocks = subprocess.check_output(
                ["debugfs", "-R", "blocks /input", "disk"], cwd=out
            ).split()
            if len(blocks) != 5:
                raise ValueError("expected five pinned cold file blocks")
            code = (
                b"GTA1"
                if node == 1
                else (b"GDB1" if direct else b"GTB1") + payload + struct.pack("<I", int(blocks[-1]))
            )
        (etc / "worker.rx").write_bytes(code)
        if worker:
            stat = subprocess.check_output(["debugfs", "-R", "stat /grant", "disk"], cwd=out)
            if populate:
                inode = int(stat.split()[1])
                grant = bytearray((etc / "persona.map").read_bytes())
                struct.pack_into("<Q", grant, len(grant) - 64, inode)
                (etc / "persona.map").write_bytes(grant)
                grant_block = int(
                    subprocess.check_output(["debugfs", "-R", "blocks /grant", "disk"], cwd=out)
                )
                with (out / "disk").open("r+b") as disk:
                    disk.seek(grant_block * 4096)
                    if disk.read(len(grant)) != (out / "grant").read_bytes():
                        raise ValueError("wrong Linux grant block")
                    disk.seek(grant_block * 4096)
                    disk.write(grant)
            elif not stat.startswith(b"Inode: 14 "):
                raise ValueError("unexpected grant inode")
        if node == 1:
            (dst / "linux.pkg").write_bytes(resident_set(glenda, arch))
            return
        with (out / "disk").open("rb") as disk, (dst / "boot.pages").open("xb") as pages:
            for i in range(65536):
                data = disk.read(4096)
                if i == block and data != b"K" * 4096:
                    raise ValueError("bad cache page")
                if data != bytes(4096):
                    pages.write(struct.pack("<I", i) + data)
    (dst / "linux.pkg").write_bytes(resident_set(glenda, arch))


def check_disk(scratch, blocked):
    with (scratch / "disk-3.raw").open("rb") as src, (scratch / "part").open("xb") as dst:
        src.seek(32 * run.MIB)
        shutil.copyfileobj(src, dst)
    subprocess.run(["e2fsck", "-fn", "part"], cwd=scratch, check=True)
    if blocked:
        subprocess.run(
            ["debugfs", "-R", "dump /handoff replacement", "part"], cwd=scratch, check=True
        )
        if (scratch / "replacement").read_bytes() != b"Fresh-C!":
            raise ValueError("unexpected replacement on C")
    path = "/renamed" if blocked else "/handoff"
    subprocess.run(["debugfs", "-R", f"dump {path} out", "part"], cwd=scratch, check=True)
    if (scratch / "out").read_bytes() != b"Glenda-AGlenda-BLinux-B!" + b"a" * (4096 - 24):
        raise ValueError("unexpected C file")


def exchange(g, conn, req, expect):
    conn.sendall(req)
    got = bytearray()
    deadline = time.monotonic() + conn.gettimeout()
    while len(got) < len(expect):
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise TimeoutError(f"timeout reading {req!r}")
        readable, _, _ = select.select([conn], [], [], min(remaining, 0.25))
        if not readable:
            for i in g.live:
                g.check(i)
            continue
        part = conn.recv(len(expect) - len(got))
        if not part:
            break
        got.extend(part)
    if got != expect:
        raise RuntimeError((req, got))


def exercise(opts):
    run.bridge()
    members = run.test_identities()
    result = dict(arch=opts.arch, profile=opts.profile, worker=opts.worker)
    if opts.wait_owner:
        result["wait_owner"] = True
    if opts.blocked:
        result["blocked"] = True
    if opts.remote_aio:
        result["remote_aio"] = True
    if opts.nginx:
        result["sendfile"] = opts.sendfile
    with tempfile.TemporaryDirectory(prefix="glenda-keeper-") as tmp:
        scratch = Path(tmp)
        run.volumes(scratch, argparse.Namespace(workload="handles") if opts.blocked else opts)
        folder = scratch / "fresh"
        folder.mkdir()
        with IsolatedRC(opts, folder) as rc:

            class Deployment:
                app = rc.deployment.app
                identifier = staticmethod(rc.deployment.identifier)

                @property
                def space(self):
                    return rc.deployment.space

                def install(self, i, root, glenda):
                    rc.deployment.install(i, root, glenda)
                    if i == 2 or i == 1 and opts.worker:
                        install(
                            root,
                            glenda,
                            opts.arch,
                            i,
                            opts.worker,
                            opts.nginx,
                            opts.sendfile,
                            opts.remote_aio,
                            opts.blocked,
                            opts.wait_owner,
                            opts.http_wire,
                            opts.direct_sockets,
                        )

            run.build(opts, members, folder, True, opts.profile, Deployment())
            with run.Guests(opts, scratch, "fresh") as g:
                for i in run.NODES:
                    g.start(i, rc.deployment.qemu(i))
                result["online"] = g.online()
                g.wait_for({3: [b"GLENDA:KEEP C stream listener=8080"]})
                addr = ("10.65.0.3", 8080)
                with socket.create_connection(addr, timeout=opts.timeout) as old:
                    if opts.http_wire:
                        from keeper_wire import Wire

                        wire = Wire()
                        wire.roundtrip(g, old, 0)
                    else:
                        exchange(g, old, b"before-A", b"aaaaaaaa")
                    if opts.profile:
                        rc.active()
                    else:
                        rc.sample("active")
                    source = g.live[1]
                    adapter = rc.nic.vms[1]
                    result["before_stop"] = {"client": old.getsockname(), "peer": old.getpeername()}
                    g.withdraw(
                        {
                            1: [
                                b"GLENDA:HANDOFF A COMMIT old-flush=denied",
                                b"GLENDA:HANDOFF A ready-to-stop volume-only",
                                b"GLENDA:REVIEW gate=",
                                f"GLENDA:NODE completed id=1 workload={opts.workload}".encode(),
                            ],
                            2: [
                                b"GLENDA:HANDOFF B active mount=8 volume=42 waiting-for-A",
                                b"KEEP B open",
                            ],
                            3: [b"GLENDA:HANDOFF C writer=B volume=42 mount=8"],
                        },
                        rc,
                    )
                    if source.poll() is None or adapter.poll() is None:
                        raise RuntimeError("source still running")
                    result["stopped"] = [(p.pid, p.returncode) for p in (source, adapter)]
                    if opts.http_wire:
                        wire.roundtrip(g, old, 1)
                    else:
                        exchange(g, old, b"after--A", b"Glenda-B")
                    with socket.create_connection(addr, timeout=opts.timeout) as fresh:
                        result["after_stop"] = {
                            "old": old.getsockname(),
                            "new": fresh.getsockname(),
                        }
                        if opts.http_wire:
                            wire.roundtrip(g, fresh, 2)
                            result["http_wire"] = wire.receipts
                            if opts.direct_sockets:
                                result["direct_sockets"] = True
                        else:
                            exchange(
                                g, fresh, b"confirm!", b"Fresh-C!" if opts.blocked else b"Linux-B!"
                            )
                g.wait_for(
                    {
                        2: [
                            b"KEEP PASS new-connection",
                            b"KEEP B flushed",
                            b"GLENDA:LINUX relay retired node=2",
                            f"GLENDA:NODE completed id=2 workload={opts.workload}".encode(),
                        ]
                    }
                )
                rc.sample("final")
                if not opts.profile and any(
                    any(lane.values())
                    for phase in rc.data["phases"].values()
                    for obj in phase.values()
                    for lane in obj["lanes"].values()
                ):
                    raise RuntimeError("RC traffic under TLS profile")
            result["rxe"] = rc.data
        check_disk(scratch, opts.blocked)
        if opts.blocked:
            result["replacement_sha256"] = hashlib.sha256(
                (scratch / "replacement").read_bytes()
            ).hexdigest()
        result["handoff_sha256"] = hashlib.sha256((scratch / "out").read_bytes()).hexdigest()
        (opts.report / "unverified.json").write_text(json.dumps(result))
        result["receipts"] = verify(opts.report, result)
        (opts.report / "unverified.json").unlink()
    (opts.report / "membership.json").write_text(json.dumps(result, indent=2) + "\n")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("arch", choices=run.PLATFORMS)
    for name in ("glenda", "rxe", "root", "report"):
        p.add_argument("--" + name, type=Path, required=True)
    p.add_argument(
        "--allow-isolated-rc", action="store_true", help="explicitly select isolated profile 1"
    )
    p.add_argument("--dev-slice", action="store_true")
    p.add_argument("--timeout", type=int, default=240)
    p.add_argument("--isolated", action="store_true", help=argparse.SUPPRESS)
    p.add_argument(
        "--worker",
        action="store_true",
        help="run a Linux clone child on A and resume its read on B",
    )
    p.add_argument("--nginx", type=Path, help="Alpine package cache for HTTP range probes")
    p.add_argument("--remote-aio", action="store_true", help="dispatch the Nginx aio thread to A")
    p.add_argument(
        "--blocked", action="store_true", help="hand back a registered futex continuation"
    )
    p.add_argument(
        "--wait-owner", action="store_true", help="transfer live shared futex waits from A"
    )
    p.add_argument(
        "--http-wire",
        action="store_true",
        help="forward external HTTP requests and preserve raw responses",
    )
    p.add_argument(
        "--direct-sockets",
        action="store_true",
        help="bind Nginx to the C listener via the network service",
    )
    p.add_argument("--sendfile", action="store_true")
    opts = p.parse_args()
    if opts.nginx and (not opts.worker or opts.arch != "x86_64"):
        p.error("--nginx requires --worker on x86_64")
    if opts.direct_sockets and not opts.http_wire:
        p.error("--direct-sockets requires --http-wire")
    if opts.http_wire and not opts.wait_owner:
        p.error("--http-wire requires --wait-owner")
    if opts.wait_owner and not opts.blocked:
        p.error("--wait-owner requires --blocked")
    if opts.blocked and not opts.remote_aio:
        p.error("--blocked requires --remote-aio")
    if opts.remote_aio and not opts.nginx:
        p.error("--remote-aio requires --nginx")
    if opts.sendfile and not opts.nginx:
        p.error("--sendfile requires --nginx")
    if opts.timeout <= 0:
        p.error("positive timeout required")
    opts.glenda = opts.glenda.resolve(strict=True)
    opts.workload = "linux-keeper-worker" if opts.worker else "linux-keeper"
    opts.profile = int(opts.allow_isolated_rc)
    opts.transfer, opts.web = (
        1,
        5
        if opts.direct_sockets
        else 4
        if opts.http_wire
        else 3
        if opts.wait_owner
        else 2
        if opts.blocked
        else int(opts.remote_aio),
    )
    opts.debug = opts.web_libc = False
    opts.cold_only = True
    os.umask(0o077)
    if not opts.isolated:
        subprocess.run(
            [
                "unshare",
                "--user",
                "--map-root-user",
                "--net",
                sys.executable,
                "-B",
                str(Path(__file__).resolve()),
                *sys.argv[1:],
                "--isolated",
            ],
            check=True,
        )
        return
    opts.report.mkdir(parents=True, exist_ok=False)
    exercise(opts)


if __name__ == "__main__":
    main()
