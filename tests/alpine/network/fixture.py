#!/usr/bin/env python3
"""N1 DNS and HTTPS fixture. Launch the supplied command in a loopback-only namespace."""

import argparse
import contextlib
import http.server
import json
import math
import os
from pathlib import Path
import socket
import socketserver
import ssl
import struct
import subprocess
import sys
import threading
import time
from urllib.parse import urlsplit

sys.dont_write_bytecode = True
from prepare import FILE, INDEX, MAGIC, PINS, prepare, require, sha

SERVICE = "198.51.100.53"
MIRROR = "mirror.n1.test"
WRONG = "wrong.n1.test"
CACHE = "cache.n1.test"
FALLBACK = "fallback.n1.test"
TIMEOUT = "timeout.n1.test"


class Fixture:
    def __init__(self, root):
        self.root = root
        manifest = json.loads((root / "manifest.json").read_text())
        arch = manifest["arch"]
        self.files = {}
        for name in (FILE, MAGIC, INDEX):
            path = root / "main" / arch / name
            require(sha(path) == manifest["packages"][name], f"modified mirror entry {name}")
            for variant in ("main", "bad-index", "bad-package"):
                bad = variant == "bad-index" and name == INDEX or variant == "bad-package" and name == FILE
                self.files[f"/{variant}/{arch}/{name}"] = root / "bad" / name if bad else path
        self.lock = threading.RLock()
        self.cache = {}
        self.serial = 0
        self.pause = threading.Event()
        self.interrupt = os.getenv("GLENDA_N1_INTERRUPT") == "libmagic"

    def event(self, kind, **fields):
        with self.lock, (self.root / "events.jsonl").open("a") as log:
            print(json.dumps(dict(kind=kind, ns=time.monotonic_ns(), **fields)), file=log)

    def address(self, name):
        # Positive caching is in the controlled resolver, independent of any
        # guest-side caching. The authoritative test record rotates on lookup.
        with self.lock:
            now = time.monotonic()
            cached = self.cache.get(name)
            if cached and cached[1] > now:
                return cached[0], math.ceil(cached[1] - now), "hit"
            ttl, address = 60, SERVICE
            if name == CACHE:
                self.serial = self.serial % 254 + 1
                ttl, address = 2, f"192.0.2.{self.serial}"
            self.cache[name] = address, now + ttl
            self.event("origin", name=name, address=address, ttl=ttl)
            return address, ttl, "expired" if cached else "miss"

    def dns(self, data, transport):
        if len(data) < 17 or data[2] & 0xf8 or data[4:6] != b"\0\1":
            return None
        cursor, labels = 12, []
        while cursor < len(data) and data[cursor]:
            length = data[cursor]
            if length > 63 or cursor + length + 1 > min(len(data), 267):
                return None
            labels.append(data[cursor+1:cursor+length+1].decode("ascii", "replace"))
            cursor += 1 + length
        if cursor + 5 > len(data):
            return None
        name = ".".join(labels).lower()
        record, family = struct.unpack_from("!HH", data, cursor + 1)
        question = data[12:cursor+5]
        details = dict(name=name, transport=transport, rr=record)
        flags = 0x8080 | ((data[2] & 1) << 8)
        answer = b""
        if name == TIMEOUT:
            self.event("dns", result="timeout", **details)
            return None
        if name == FALLBACK and transport == "udp":
            flags |= 0x200
            result = "truncated"
        elif name not in (MIRROR, WRONG, FALLBACK, CACHE):
            flags |= 3
            result = "nxdomain"
        elif record != 1 or family != 1:
            result = "nodata"
        else:
            address, ttl, result = self.address(name)
            details.update(address=address, ttl=ttl)
            answer = struct.pack("!HHHIH4s", 0xc00c, 1, 1, ttl, 4, socket.inet_aton(address))
        self.event("dns", result=result, **details)
        return data[:2] + struct.pack("!HHHHH", flags, 1, int(bool(answer)), 0, 0) + question + answer


class Datagram(socketserver.BaseRequestHandler):
    def handle(self):
        data, sock = self.request
        reply = self.server.fixture.dns(data, "udp")
        if reply:
            sock.sendto(reply, self.client_address)


class Stream(socketserver.StreamRequestHandler):
    timeout = 5

    def handle(self):
        while True:
            prefix = self.rfile.read(2)
            if len(prefix) != 2:
                return
            size, = struct.unpack("!H", prefix)
            if not 17 <= size <= 4096:
                return
            data = self.rfile.read(size)
            if len(data) != size:
                return
            result = self.server.fixture.dns(data, "tcp")
            if result:
                self.wfile.write(struct.pack("!H", len(result)) + result)


class Mirror(http.server.BaseHTTPRequestHandler):
    timeout = 15

    def log_message(self, *args):
        pass

    def do_HEAD(self):
        self.serve(False)

    def do_GET(self):
        self.serve(True)

    def serve(self, body):
        path = urlsplit(self.path).path
        fixture = self.server.fixture
        source = fixture.files.get(path)
        if source is None:
            fixture.event("https", path=path, status=404)
            self.send_error(404)
            return
        data = source.read_bytes()
        self.send_response(200)
        self.send_header("Content-Type", "application/octet-stream")
        self.send_header("Content-Length", str(len(data)))
        self.send_header("Connection", "close")
        self.end_headers()
        if body and fixture.interrupt and path.endswith("/" + MAGIC) and path.startswith("/main/"):
            # The complete signed response remains intact in memory. Stop
            # sending after a real TLS prefix until this run loses power.
            self.wfile.write(data[:131072])
            fixture.event("transfer-paused", path=path, sent=131072, total=len(data),
                          tls=self.connection.version(), sha256=sha(source))
            fixture.pause.set()
            time.sleep(15)
            return
        if body:
            self.wfile.write(data)
        fixture.event("https", path=path, method=self.command, status=200,
                      size=len(data), tls=self.connection.version(), sha256=sha(source))


class TLS(http.server.ThreadingHTTPServer):
    def get_request(self):
        client, address = self.socket.accept()
        client.settimeout(10)
        try:
            return self.ctx.wrap_socket(client, server_side=True), address
        except OSError as error:
            client.close()
            self.fixture.event("tls-error", error=str(error))
            raise


def serve(root, command):
    # This entry point is internal. Never start the test resolver on the host.
    require(len(socket.if_nameindex()) == 1 and socket.if_nameindex()[0][1] == "lo",
            "expected isolated network namespace")
    subprocess.run(["ip", "link", "set", "lo", "up"], check=True)
    subprocess.run(["ip", "addr", "add", SERVICE + "/32", "dev", "lo"], check=True)
    fixture = Fixture(root)
    with contextlib.ExitStack() as scope:
        udp = scope.enter_context(socketserver.UDPServer((SERVICE, 53), Datagram))
        tcp = scope.enter_context(socketserver.ThreadingTCPServer((SERVICE, 53), Stream))
        https = scope.enter_context(TLS((SERVICE, 18443), Mirror))
        https.ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        https.ctx.load_cert_chain(root / "server.pem", root / "server.key")
        https.ctx.set_servername_callback(lambda conn, name, ctx: fixture.event("sni", name=name))
        for server in (udp, tcp, https):
            server.fixture = fixture
            server.daemon_threads = True
            threading.Thread(target=server.serve_forever, args=(0.05,), daemon=True).start()
            scope.callback(server.shutdown)
        fixture.event("start")
        if fixture.interrupt:
            require(Path(command[0]).name in ("qemu-system-riscv64", "qemu-system-aarch64", "qemu-system-x86_64", "qemu-system-loongarch64"),
                    "interruption requires a QEMU child")
        with subprocess.Popen(command) as child:
            if fixture.interrupt:
                while child.poll() is None:
                    if fixture.pause.wait(0.05):
                        # Give the guest time to drain the prefix, then kill
                        # only the QEMU process this fixture just launched.
                        time.sleep(0.4)
                        child.kill()
                        fixture.event("power-loss", pid=child.pid)
                        break
            code = child.wait()
        fixture.event("stop", code=code)
        return code if code >= 0 else 128 - code


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_subparsers(dest="mode", required=True)
    build = mode.add_parser("prepare")
    build.add_argument("arch", choices=PINS)
    build.add_argument("out", type=Path)
    build.add_argument("--offline", action="store_true")
    for name in ("run", "_serve"):
        start = mode.add_parser(name)
        start.add_argument("out", type=Path)
        start.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    root = args.out.resolve()
    if args.mode == "prepare":
        prepare(args.arch, root, args.offline)
        return 0
    command = args.command
    if command[:1] == ["--"]:
        command = command[1:]
    require(command, "missing child command")
    if args.mode == "run":
        os.execvp("unshare", ["unshare", "--user", "--map-root-user", "--net",
                              sys.executable, str(Path(__file__).resolve()), "_serve", str(root),
                              "--", *command])
    return serve(root, command)


if __name__ == "__main__":
    sys.exit(main())
