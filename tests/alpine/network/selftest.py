#!/usr/bin/env python3
"""Host-only protocol checks. Must run under the fixture's private namespace."""

import hashlib
import http.client
import json
from pathlib import Path
import socket
import ssl
import struct
import sys
import time

sys.dont_write_bytecode = True
from fixture import CACHE, FALLBACK, FILE, INDEX, MAGIC, MIRROR, TIMEOUT, WRONG


def query(name, tcp=False):
    qname = b"".join(bytes([len(s)]) + s.encode() for s in name.split(".")) + b"\x00"
    packet = struct.pack("!6H", 42, 256, 1, 0, 0, 0) + qname + struct.pack("!HH", 1, 1)
    with socket.socket(type=socket.SOCK_STREAM if tcp else socket.SOCK_DGRAM) as s:
        s.settimeout(1)
        s.connect(("198.51.100.53", 53))
        if tcp:
            s.sendall(struct.pack("!H", len(packet)) + packet)
            size, = struct.unpack("!H", s.recv(2, socket.MSG_WAITALL))
            reply = s.recv(size, socket.MSG_WAITALL)
        else:
            s.sendall(packet)
            reply = s.recv(512)
    tx, flags, questions, count, _, _ = struct.unpack_from("!6H", reply)
    assert tx == 42 and questions == 1 and flags & 0x8000
    return flags & 0x20f, socket.inet_ntoa(reply[-4:]) if count else None


def get(ctx, host, path):
    with socket.create_connection(("198.51.100.53", 18443), timeout=5) as raw:
        with ctx.wrap_socket(raw, server_hostname=host) as client:
            client.sendall(f"GET {path} HTTP/1.0\r\nHost: {host}\r\n\r\n".encode())
            with http.client.HTTPResponse(client) as response:
                response.begin()
                assert response.status == 200
                return response.read()


def main(root):
    assert socket.if_nameindex() == [(1, "lo")]
    assert query(MIRROR) == query(WRONG) == (0, "198.51.100.53")
    assert query("missing.n1.test") == (3, None)
    assert query(FALLBACK) == (0x200, None)
    assert query(FALLBACK, True) == (0, "198.51.100.53")
    cached = query(CACHE)
    assert cached == query(CACHE)
    try:
        query(TIMEOUT)
        raise AssertionError("unexpected timeout answer")
    except TimeoutError:
        pass
    time.sleep(1.1)
    assert cached != query(CACHE)
    context = ssl.create_default_context(cafile=root / "ca-certificates.crt")
    manifest = json.loads((root / "manifest.json").read_text())
    arch = manifest["arch"]
    for name in (FILE, MAGIC, INDEX):
        content = get(context, MIRROR, f"/main/{arch}/{name}")
        assert hashlib.sha256(content).hexdigest() == manifest["packages"][name]
        if name != MAGIC:
            variant = "bad-index" if name == INDEX else "bad-package"
            assert get(context, MIRROR, f"/{variant}/{arch}/{name}") != content
    try:
        get(context, WRONG, f"/main/{arch}/{INDEX}")
        raise AssertionError("wrong hostname was accepted")
    except ssl.SSLCertVerificationError as error:
        assert "hostname" in error.verify_message.lower()
    print(f"Host fixture {arch} DNS, TLS and mirror checks passed")


if __name__ == "__main__":
    main(Path(sys.argv[1]))
