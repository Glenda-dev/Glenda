"""Bounded HTTP/1.1 exchanges on C's externally visible TCP port."""

import secrets
import select
import socket
import time


def request(step, nonce):
    path, span = [("handoff", "0-7"), ("renamed", "8-15"), ("handoff", "0-7")][step]
    return f"GET /{path} HTTP/1.1\r\nHost: localhost\r\nRange: bytes={span}\r\nX-Glenda: {nonce}\r\n\r\n".encode(
        "ascii"
    )


def validate(step, nonce, raw):
    header, body = raw.split(b"\r\n\r\n", 1)
    lines = header.decode("ascii").split("\r\n")
    if lines[0] != "HTTP/1.1 206 Partial Content":
        raise ValueError(lines[0])
    headers = {}
    for line in lines[1:]:
        key, value = line.split(": ", 1)
        key = key.lower()
        if key in headers:
            raise ValueError("duplicate HTTP field")
        headers[key] = value
    expected = {
        "x-glenda": nonce,
        "x-worker": "6",
        "x-count": ["1", "2", "1"][step],
        "content-range": "bytes " + ["0-7/4096", "8-15/4096", "0-7/8"][step],
        "content-length": "8",
    }
    if any(headers.get(k) != v for k, v in expected.items()) or "transfer-encoding" in headers:
        raise ValueError((headers, expected))
    if body != [b"aaaaaaaa", b"Glenda-B", b"Fresh-C!"][step]:
        raise ValueError("HTTP body")
    return int(headers["x-connection"])


class Wire:
    def __init__(self):
        self.nonces = [secrets.token_hex(16) for _ in range(3)]
        self.receipts = []
        self.skip = 0

    def roundtrip(self, g, conn, step):
        nonce = self.nonces[step]
        req = request(step, nonce)
        conn.sendall(req[self.skip :])
        self.skip = 0
        if step == 1:
            conn.shutdown(socket.SHUT_WR)
        deadline = time.monotonic() + conn.gettimeout()
        raw = bytearray()
        while len(raw) < 1024:
            if time.monotonic() >= deadline:
                raise TimeoutError("external HTTP")
            if not select.select([conn], [], [], 0.25)[0]:
                for i in g.live:
                    g.check(i)
                continue
            part = conn.recv(1024 - len(raw))
            if not part:
                break
            raw.extend(part)
            header, sep, body = raw.partition(b"\r\n\r\n")
            if sep and len(body) >= 8:
                break
        validate(step, nonce, bytes(raw))
        self.receipts.append(dict(nonce=nonce, response=raw.decode("ascii")))
        if step == 0:
            nxt = request(1, self.nonces[1])
            self.skip = len(nxt) - 20
            conn.sendall(nxt[: self.skip])
        elif step == 1 and conn.recv(1) != b"":
            raise ValueError("unexpected bytes after half-close")
