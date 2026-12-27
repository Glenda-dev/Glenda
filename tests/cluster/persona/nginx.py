"""Prepare a private Linux volume with an unmodified Alpine nginx binary."""

import argparse
import json
from pathlib import Path
import subprocess
import tarfile
import hashlib
from itertools import groupby
from check import TARGET, Guest, digest, require

HERE = Path(__file__).resolve().parent
LOCK = json.loads((HERE / "packages.json").read_text())


def packages(arch, cache, download=False):
    names = LOCK[arch]
    for name, expected in names.items():
        if name.endswith(".apk"):
            path = cache / arch / name
            if not path.exists():
                require(
                    download, f"Missing {path}. Run nginx.py --prepare-only before network isolation"
                )
                path.parent.mkdir(parents=True, exist_ok=True)
                url = f"https://dl-cdn.alpinelinux.org/alpine/v3.25/main/{arch}/{name}"
                subprocess.run(
                    ["curl", "-fsSL", "--max-time", "90", url, "-o", path.with_suffix(".partial")],
                    check=True,
                )
                require(digest(path.with_suffix(".partial")) == expected, f"download digest: {path}")
                path.with_suffix(".partial").replace(path)
        else:
            path = TARGET / "alpine" / arch / "source" / name
        require(digest(path) == expected, f"package digest: {path}")
        yield path


def server_files(out, arch, cache, sendfile, trace, *, keeper=False, wire=False, direct=False):
    files = out / "fs"
    for folder in [
        "etc/nginx",
        "usr/sbin",
        "usr/lib",
        "lib",
        "var/log/nginx",
        "var/lib/nginx/tmp",
        "var/lib/nginx/logs",
        "run/nginx",
        "www",
        "tmp",
    ]:
        (files / folder).mkdir(parents=True, exist_ok=True)
    for pkg in packages(arch, cache):
        with tarfile.open(pkg) as archive:
            for entry in archive:
                name = entry.name.removeprefix("./")
                if not entry.isfile() or name not in {
                    "usr/sbin/nginx",
                    "usr/lib/libssl.so.3",
                    "usr/lib/libcrypto.so.3",
                    "usr/lib/libz.so.1.4",
                    f"lib/ld-musl-{arch}.so.1",
                    "usr/lib/libpcre2-8.so.0.16.1",
                }:
                    continue
                dst = files / name
                dst.write_bytes(archive.extractfile(entry).read())
                dst.chmod(0o755)
    for link, name in [
        (f"lib/libc.musl-{arch}.so.1", f"ld-musl-{arch}.so.1"),
        ("usr/lib/libz.so.1", "libz.so.1.4"),
        ("usr/lib/libpcre2-8.so.0", "libpcre2-8.so.0.16.1"),
    ]:
        require((files / link).with_name(name).is_file(), name)
        (files / link).symlink_to(name)
    if trace:
        (files / "etc/glenda.trace").write_bytes(b"all\n")
    (files / "etc/passwd").write_text("root:x:0:0:root:/:/bin/sh\n")
    (files / "etc/group").write_text("root:x:0:\n")
    proof = (
        """
    add_header X-Glenda $http_x_glenda always;
    add_header X-Worker $pid always;
    add_header X-Connection $connection always;
    add_header X-Count $connection_requests always;
"""
        if wire
        else ""
    )
    (files / "etc/nginx/nginx.conf").write_text(f"""
daemon off;
master_process on;
worker_processes 1;
user root root;
error_log stderr notice;
pid /nginx.pid;
thread_pool default threads=1;
events {{ use epoll; worker_connections 128; }}
http {{
    access_log off;{proof}
    aio threads;
    sendfile {"on" if sendfile else "off"};
    server {{ listen {"0.0.0.0:8080" if direct else "127.0.0.1:18081" if keeper else "127.0.0.1:18080"}; root {"/" if keeper else "/www"}; }}
}}
""")
    return files


def image(out, arch, cache, sendfile=False, trace=False, keepalive=False):
    files = server_files(out, arch, cache, sendfile, trace)
    (files / "www/fixture").write_bytes(bytes(i % 251 for i in range(524301)))
    subprocess.run(
        [
            "clang",
            f"--target={arch}-linux-gnu",
            "-static",
            "-nostdlib",
            "-ffreestanding",
            "-fno-stack-protector",
            "-fno-pie",
            "-fuse-ld=lld",
            "-Os",
            *(["-DWEB_KEEPALIVE=1"] if keepalive else []),
            f"-Wl,-T,{HERE / 'remote.ld'},-z,max-page-size=4096",
            "-o",
            files / "worker",
            HERE / "web.c",
        ],
        check=True,
    )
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
            "-d",
            files,
            out / "disk",
            "256M",
        ],
        check=True,
    )
    return digest(files / "usr/sbin/nginx")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--arch", default="aarch64", choices=LOCK.keys())
    p.add_argument("--cache", required=True, type=Path)
    p.add_argument("--prepare-only", action="store_true")
    p.add_argument("--image", type=Path)
    p.add_argument("--output", type=Path)
    p.add_argument("--sendfile", action="store_true")
    p.add_argument("--trace", action="store_true")
    opts = p.parse_args()
    if opts.prepare_only:
        for name in packages(opts.arch, opts.cache, True):
            print(name)
        raise SystemExit(0)
    if not opts.image or not opts.output:
        p.error("--image and --output required for a local run")
    opts.output.mkdir(parents=True, exist_ok=False)
    print(image(opts.output, opts.arch, opts.cache, opts.sendfile, opts.trace), flush=True)
    with Guest(
        opts.arch,
        opts.output / "boot",
        opts.output / "disk",
        opts.image,
        cmdline="glenda.log=audit init=/worker" + (" trace=syscalls" if opts.trace else ""),
    ) as g:
        g.expect("WEB PASS graceful", 80)
        g.finish()


def verify_web(guests, owner, worker, observer):
    import re

    require(
        b"WEB PASS bytes=524301 tcp=duplex" in owner and b"WEB PASS graceful" in owner,
        "HTTP byte equality and exit",
    )
    require(b"GLENDA:LINUX" not in observer and b"GLENDA:LINUX bound peer=2" in owner, "participant set")
    require(
        b'using the "epoll" event method' in owner
        and b"nginx/1.30.9" in owner
        and b"start worker process 3" in owner,
        "Nginx worker",
    )
    ident = re.findall(rb"GLENDA:LINUX thread tid=(\d+) epoch=(\d+) tls=0x([a-f0-9]+)", owner)
    require(
        len(ident) == 1 and int(ident[0][0]) > 3 and int(ident[0][2], 16) > 0, "Linux thread identity"
    )
    tid, epoch, tls = ident[0]
    require(re.findall(rb"GLENDA:LINUX executor epoch=(\d+)", worker) == [epoch], "peer epoch")
    traps = re.findall(rb"GLENDA:REMOTE syscall tid=(\d+) seq=(\d+) nr=(\d+)", worker)
    require(
        all(t == tid and int(s) == i for i, (t, s, _) in enumerate(traps, 1)), "remote thread sequence"
    )
    calls = [int(row[2]) for row in traps]
    pending = re.findall(rb"GLENDA:LINUX local tid=3 while pending tid=(\d+) seq=(\d+)", owner)
    require(
        pending and all(peer == tid and 1 <= int(seq) <= len(calls) for peer, seq in pending),
        "no worker process execution during remote thread dispatch",
    )
    pread, write, sendfile = (17, 1, 40) if guests.opts.arch == "x86_64" else (67, 64, 71)
    x86 = guests.opts.arch == "x86_64"
    epoll, eventfd, accept, opens = ((232, 281), 290, 288, (2, 257)) if x86 else ((22,), 19, 242, (56,))
    source = sendfile if guests.opts.linux_sendfile else pread
    trace = re.findall(
        rb"GLENDA:TRACE t=(\d+) a=(\d+) b=0x([a-f0-9]+) c=0x([a-f0-9]+) d=0x([a-f0-9]+)", owner
    )

    def rows(t, n):
        return [
            (int(b, 16), int(c, 16), int(d, 16)) for pid, a, b, c, d in trace if pid == t and int(a) == n
        ]

    require(any(rows(b"3", n) for n in epoll), "worker epoll")
    notifications = rows(tid, write)
    reads = rows(tid, source)
    require(
        len(reads) == calls.count(source) > 1 and len(notifications) == calls.count(write) == len(reads),
        "owner and executor disagree about worker I/O",
    )
    require(
        all(d == 8 and b in {v for _, _, v in rows(b"3", eventfd)} for b, _, d in notifications),
        "worker thread must signal an eventfd from worker process",
    )
    fds = {c if source == sendfile else b for b, c, _ in reads}
    extra = {}
    sockets = [v for _, _, v in rows(b"3", accept) if v < (1 << 31)]
    extended = b"WEB PASS sockets=2 reused=1 ranges=4097,65549" in owner
    if extended:
        require(len(sockets) == len(set(sockets)) == 2, "two simultaneous TCP connections")
        require(sum(n for _, _, n in reads) == 524301 + 4097 + 65549, "incomplete HTTP file progress")
        extra = dict(accepted=sockets, ranges=[4097, 65549], reused=True)
    require(
        (len(fds) == 1 or extended and 1 < len(fds) <= 3)
        and fds <= {v for op in opens for _, _, v in rows(b"3", op)},
        "original file descriptor",
    )
    if source == sendfile:
        require({b for b, _, _ in reads} <= {v for _, _, v in rows(b"3", accept)}, "original socket")
        if extended:
            progress = [(b, n) for b, _, n in reads]
            require(
                [(b, sum(n for _, n in group)) for b, group in groupby(progress, key=lambda row: row[0])]
                == [(sockets[0], 524301), (sockets[1], 4097), (sockets[0], 65549)],
                "old socket did not continue",
            )
    binary = None
    for pkg in packages(guests.opts.arch, guests.opts.web_root):
        if pkg.name.startswith("nginx-"):
            with tarfile.open(pkg) as archive:
                binary = archive.extractfile("usr/sbin/nginx").read()

    require(binary, "missing nginx executable")
    stops = re.findall(rb"GLENDA:LINUX cohort stopped roots=([1-9]\d*) promoted=(\d+)", owner)
    validations = re.findall(rb"GLENDA:LINUX cohort validated pages=([1-9]\d*)", worker)
    require(len(stops) == len(validations) > 0 and int(stops[0][1]) > 0, "mapping transition")
    require(calls[-1] == (60 if x86 else 93), "worker exit")
    for i, log in enumerate((owner, worker), 1):
        require(f"GLENDA:LINUX retired node={i} seq={len(calls)}".encode() in log, "stale replica")
    return dict(
        nginx="1.30.9-r0",
        worker_pid=3,
        tid=int(tid),
        tls=int(tls, 16),
        epoch=int(epoch),
        bytes=524301 + (4097 + 65549 if extended else 0),
        file_fd=reads[0][1 if source == sendfile else 0],
        **extra,
        eventfd_writes=len(notifications),
        nginx_sha256=hashlib.sha256(binary).hexdigest(),
        transport="Portal",
        syscalls=calls,
        pread=calls.count(pread),
        sendfile=calls.count(sendfile),
        configured_sendfile=guests.opts.linux_sendfile,
    )
