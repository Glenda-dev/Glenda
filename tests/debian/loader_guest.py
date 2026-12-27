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
        with conn:
            for j in range(MESSAGES):
                packet = read_packet(conn)
                assert packet == bytes([seq, i, j, 7]) * (SIZE // 4)
                conn.sendall(packet)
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
    return sorted(durations)

SQL = ("BEGIN; CREATE TABLE IF NOT EXISTS t(id INTEGER PRIMARY KEY,v BLOB); DELETE FROM t;"
       "WITH RECURSIVE n(x) AS (VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<64)"
       " INSERT INTO t SELECT x,zeroblob(512) FROM n; COMMIT;"
       "SELECT count(*),sum(id),sum(length(v)) FROM t; PRAGMA integrity_check;")


def parallel(seq, mode):
    times = []
    start = CLOCK()
    if mode == 'tcp':
        timers = transfer(seq)
        assert min(timers) >= 2_000_000
        return [CLOCK()-start] + timers
    children = []
    repeat = 5 if mode == 'many' else 1
    for i in range(LANES):
        db = ":memory:" if mode == 'ram' else f"{seq}-{mode}-{i}.db"
        argv = ["/usr/bin/sqlite3", "-batch", "-bail", db, "PRAGMA synchronous=FULL;" + SQL*repeat]
        if mode == 'true':
            argv = ["/usr/bin/true"]
        pid = os.fork()
        if not pid:
            if mode == 'fork':
                os._exit(0)
            output = os.open(f"result{i}", os.O_CREAT | os.O_TRUNC | os.O_WRONLY, 0o600)
            os.dup2(output, 1)
            os.execv(argv[0], argv)
        children.append(pid)
        times.append(CLOCK()-start)
    results = [os.waitpid(pid, 0) for pid in children]
    assert results == [(pid, 0) for pid in children], results
    if mode != 'fork':
        for i in range(LANES):
            with open(f"result{i}", "rb") as f:
                assert f.read() == (b"" if mode == 'true' else b"64|2080|32768\nok\n" * repeat)
    return [CLOCK()-start] + times


modes = ["fork","true","ram","full","many","tcp"]
for seq in range(5):
    for mode in (modes if seq%2 == 0 else modes[::-1]):
        print("TAIL", seq, mode, *parallel(seq,mode),flush=True)
print("TAIL-PASS")
