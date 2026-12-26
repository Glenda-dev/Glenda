"""Guest-side static HTTP probe. Keep both response streams open while reading."""
from contextlib import ExitStack
from http.client import parse_headers
from pathlib import Path
import random
import socket
import time

SIZE = 256 * 1024 + 37
FIRST, LAST = 4093, 131079
PART = LAST - FIRST + 1


def check(ok, detail):
    if not ok:
        raise ValueError(detail)


def request(stack, name, extra=''):
    sock = stack.enter_context(socket.create_connection(('127.0.0.1', 8081), timeout=30))
    sock.sendall((f'GET /static.bin?{name} HTTP/1.1\r\nHost: localhost\r\n'
                  f'Connection: close\r\n{extra}\r\n').encode('ascii'))
    return stack.enter_context(sock.makefile('rb'))


def headers(stream, status, length, etag=None):
    line = stream.readline(4096)
    check(line.startswith(f'HTTP/1.1 {status} '.encode()), ('status', line))
    h = parse_headers(stream)
    check(not h.defects and 'Transfer-Encoding' not in h, 'framing')
    tags = h.get_all('ETag', [])
    check(len(tags) == 1 and len(tags[0]) > 2 and tags[0][0] == tags[0][-1] == '"', 'etag')
    check(etag is None or tags == [etag], 'changed etag')
    check(h.get_all('Content-Length', []) == ([] if status == 304 else [str(length)]), 'length')
    expected = [f'bytes {FIRST}-{LAST}/{SIZE}'] if status == 206 else []
    check(h.get_all('Content-Range', []) == expected, 'range')
    if status == 200:
        check(h.get_all('Accept-Ranges') == ['bytes'], 'accept ranges')
    return tags[0]


def exercise(payload):
    with ExitStack() as stack:
        full = request(stack, 'full')
        part = request(stack, 'part', f'Range: bytes={FIRST}-{LAST}\r\n')
        tag = headers(full, 200, SIZE)
        headers(part, 206, PART, tag)
        # Pace both clients, checking every byte including the unaligned endpoints.
        for offset in range(0, SIZE, 2039):
            for start, length, stream in ((0, SIZE, full), (FIRST, PART, part)):
                if offset < length:
                    n = min(2039, length - offset)
                    check(stream.read(n) == payload[start+offset:start+offset+n], ('body', start, offset))
            time.sleep(0.005)
        check(full.read(1) == part.read(1) == b'', 'trailing bytes')
        same = request(stack, 'same', f'If-None-Match: {tag}\r\n')
        headers(same, 304, 0, tag)
        check(same.read(1) == b'', '304 body')


if __name__ == '__main__':
    data = random.Random(1452272).randbytes(SIZE)
    path = Path('/tmp/static.bin')
    check(path.write_bytes(data) == SIZE, 'short write')
    path.chmod(0o644)
    exercise(data)
    rows = Path('/tmp/static.access').read_text().splitlines()
    check(sorted(rows) == [f'full 200 {SIZE}', f'part 206 {PART}', 'same 304 0'], ('access', rows))
    print('nginx-static-responses-ok')
