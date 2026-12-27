"""Guest-side fixed work. Uses only modules installed on the Debian root."""
import os
import socket
import sys
import threading
import time

LANES = 4
MESSAGES = 8
SIZE = 4096
CLOCK = time.monotonic_ns
assert os.sched_getaffinity(0) == set(range(int(sys.argv[1])))
os.mkdir("/root/batch")
os.chdir("/root/batch")
socket.setdefaulttimeout(15)


def read_packet(s):
    packet = bytearray()
    while len(packet) < SIZE:
        part = s.recv(SIZE - len(packet))
        assert part
        packet.extend(part)
    return packet


def transfer(seq):
    gate = threading.Barrier(2 * LANES)
    ready = []
    durations = []
    sockets = []
    for lane in range(LANES):
        sock = socket.socket()
        sock.bind(("127.0.0.1", 0))
        sock.listen(1)
        sockets.append(sock)

    def server(i):
        gate.wait(timeout=30)
        conn, address = sockets[i].accept()
        assert address[0] == "127.0.0.1"
        with conn, open(f".{i}", "wb") as f:
            for j in range(MESSAGES):
                packet = read_packet(conn)
                assert packet == bytes([seq, i, j, 7]) * (SIZE // 4)
                assert f.write(packet) == SIZE
                conn.sendall(packet)
            f.flush()
            os.fsync(f.fileno())
        os.replace(f".{i}", f"data{i}")
        ready.append(i)

    def client(i):
        gate.wait(timeout=30)
        start = CLOCK()
        time.sleep(.002)
        durations.append(CLOCK() - start)
        with socket.socket() as conn:
            conn.connect(sockets[i].getsockname())
            for j in range(MESSAGES):
                payload = bytes([seq, i, j, 7]) * (SIZE // 4)
                conn.sendall(payload)
                assert read_packet(conn) == payload
        ready.append(i + LANES)

    workers = [threading.Thread(target=task, args=(i,)) for task in (server, client)
               for i in range(LANES)]
    for t in workers:
        t.start()
    for t in workers:
        t.join()
    for sock in sockets:
        sock.close()
    assert sorted(ready) == list(range(LANES * 2))
    for i in range(LANES):
        with open(f"data{i}", "rb") as f:
            assert f.read() == b"".join(bytes([seq, i, j, 7]) * (SIZE // 4)
                                         for j in range(MESSAGES))
    return sorted(durations)


def database(seq):
    children = []
    for i in range(LANES):
        pid = os.fork()
        if not pid:
            output = os.open(f"result{i}", os.O_CREAT | os.O_TRUNC | os.O_WRONLY, 0o600)
            os.dup2(output, 1)
            os.execv("/usr/bin/sqlite3", ["sqlite3", "-batch", "-bail", f"{seq}-{i}.db",
                "PRAGMA synchronous=FULL; BEGIN; CREATE TABLE t(id INTEGER PRIMARY KEY,v BLOB);"
                "WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<64)"
                " INSERT INTO t SELECT x,zeroblob(512) FROM n; COMMIT;"
                "SELECT count(*),sum(id),sum(length(v)) FROM t; PRAGMA integrity_check;"])
        children.append(pid)
    results = [os.waitpid(pid, 0) for pid in children]
    assert results == [(pid, 0) for pid in children], results
    for i in range(LANES):
        with open(f"result{i}", "rb") as f:
            assert f.read() == b"64|2080|32768\nok\n"


for seq in range(4):
    start = CLOCK()
    timers = transfer(seq)
    split = CLOCK()
    database(seq)
    end = CLOCK()
    print("BATCH", seq, split-start, end-split, *timers, flush=True)
print("BATCH-PASS")
