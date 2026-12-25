"""Guest-side CPython concurrent loopback and persistent SQLite probe."""
from concurrent.futures import ThreadPoolExecutor
import http.client
import http.server
import sqlite3
import sys
import threading

DB = '/root/http.db'
N = 4


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        i = int(self.path[1:])
        handlers.wait(timeout=15)
        value = i * i
        with sqlite3.connect(DB, timeout=15) as db:
            db.execute("insert into squares values (?, ?)", (i, value))
        payload = str(value).encode()
        self.send_response(200)
        self.send_header('Content-Length', str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


def request(i):
    gate.wait(timeout=15)
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=20)
    conn.request("GET", "/" + str(i))
    response = conn.getresponse()
    assert response.status == 200 and response.read() == str(i * i).encode()
    conn.close()


if sys.argv[1] == 'create':
    with sqlite3.connect(DB) as db:
        db.execute("create table squares (n integer primary key, square integer)")
        db.execute("insert into squares values (50,2500)")
        db.rollback()
    print('sqlite-ready', flush=True)
    gate = threading.Barrier(N)
    handlers = threading.Barrier(N)
    with http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        port = server.server_port
        print('http-ready', port, flush=True)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        with ThreadPoolExecutor(N) as clients:
            list(clients.map(request, range(1, N + 1)))
        server.shutdown()
        thread.join()
with sqlite3.connect(DB) as db:
    assert db.execute("pragma integrity_check").fetchall() == [('ok',)]
    assert db.execute("select * from squares order by n").fetchall() == [(1, 1), (2, 4), (3, 9), (4, 16)]
print('python-http-sqlite-ok')
