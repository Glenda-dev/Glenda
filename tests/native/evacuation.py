#!/usr/bin/env python3
"""External HTTP evidence only. A real supervisor supplies the A-off barrier.

Import exercise(host, port, barrier, emit, ...) or use one JSON object per line
on stdin/stdout. Match the in_flight nonce in the supervisor acknowledgement.
Never infer migration, execution overlap or the actual sendfile path from HTTP.
"""
import argparse
import hashlib
import http.client
import json
from pathlib import Path
import secrets
import socket
import sys
import time
from contextlib import contextmanager


def require(ok, why):
    if not ok:
        raise RuntimeError(why)


def exercise(host, port, barrier, emit, *, timeout=30, sendfile=False):
    """barrier(event) must return a supervisor record after guest and proxy A stop."""
    data = bytes(i % 251 for i in range(256 * 1024 + 37))
    index = (Path(__file__).parent / "nginx/index.html").read_bytes()
    nonce = secrets.token_hex(16)

    def record(stage, **fields):
        event = dict(stage=stage, run=nonce, client_ns=time.monotonic_ns(), **fields)
        emit(event)
        return event

    @contextmanager
    def connection(name):
        # Establish exactly one TCP connection, with backpressure from the SYN.
        addr = socket.getaddrinfo(host, port, type=socket.SOCK_STREAM)[0]
        with socket.socket(*addr[:3]) as sock:
            sock.settimeout(timeout)
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4096)
            sock.connect(addr[4])
            client = http.client.HTTPConnection(host, port, timeout=timeout)
            client.auto_open = False
            client.sock = sock
            record("handshake", connection=name, local=sock.getsockname(),
                   remote=sock.getpeername(), receive=sock.getsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF))
            try:
                yield client
                require(client.sock is sock and sock.fileno() >= 0, "keep-alive was lost")
            finally:
                client.close()

    def start(c, name, path, expected, span=None):
        headers = {}
        if span:
            headers["Range"] = f"bytes={span[0]}-{span[1]-1}"
        record("request", connection=name, path=path, span=span)
        c.request("GET", path, headers=headers)
        response = c.getresponse()
        require(response.status == (206 if span else 200), "HTTP status")
        require(not response.will_close and not response.chunked, "HTTP framing")
        require(response.length == len(expected), "Content-Length mismatch")
        if span:
            value = f"bytes {span[0]}-{span[1]-1}/{len(data)}"
            require(response.getheader("Content-Range") == value, "Content-Range mismatch")
        return response

    def finish(response, name, expected, prefix=b""):
        raw = bytearray(prefix)
        progress = []
        while len(raw) < len(expected):
            chunk = response.read1(min(4096, len(expected) - len(raw)))
            stamp = time.monotonic_ns()
            require(chunk, "early EOF")
            raw.extend(chunk)
            progress.append([stamp, len(raw)])
        require(raw == expected, "response bytes differ")
        record("response", connection=name, status=response.status, length=len(raw),
               progress=progress, sha256=hashlib.sha256(raw).hexdigest())

    record("begin", sendfile_requested=sendfile, file_sha256=hashlib.sha256(data).hexdigest())
    with connection("original") as c:
        response = start(c, "original", "/blocks.bin", data)
        prefix = response.read(4096)
        paused = time.monotonic_ns()
        require(prefix == data[:4096], "bad prefix")
        record("prefix", connection="original", length=len(prefix), paused_ns=paused,
               sha256=hashlib.sha256(prefix).hexdigest())
        with connection("concurrent") as other:
            span = (501, 66038)
            part = data[slice(*span)]
            finish(start(other, "concurrent", "/blocks.bin", part, span), "concurrent", part)
        event = record("in_flight", connection="original", received=len(prefix),
                       remaining=response.length)
        ack = barrier(event)
        require(ack["run"] == nonce and ack["stage"] == "A_off" and
                all(ack[key] is True for key in ("guest_stopped", "proxy_stopped",
                                                "B_active", "C_active", "original_pending"))
                and ack["socket_object"] and ack["evidence"], "missing evacuation evidence")
        record("supervisor", acknowledgement=ack)
        reading = time.monotonic_ns()
        first = response.read(1)
        require(first == data[len(prefix):len(prefix)+1], "wrong continuation byte")
        record("resumed", connection="original", offset=len(prefix), reading_ns=reading)
        finish(response, "original", data, prefix+first)
        finish(start(c, "original", "/index.html", index), "original", index)
        with connection("new") as other:
            span = (65529, len(data))
            tail = data[slice(*span)]
            finish(start(other, "new", "/blocks.bin", tail, span), "new", tail)
    return record("client_checked", server_evidence_required=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("host")
    parser.add_argument("port", type=int)
    parser.add_argument("--sendfile", action="store_true")
    parser.add_argument("--timeout", type=float, default=30)
    args = parser.parse_args()
    exercise(**vars(args), barrier=lambda _: json.loads(sys.stdin.readline()),
             emit=lambda e: print(json.dumps(e), flush=True))


if __name__ == "__main__":
    main()
