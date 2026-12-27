#!/usr/bin/env python3
"""Drive the native Nginx worker through its TCP listener on an immutable ESP.

Use separate cold boots for supervision, HTTP + scheduling evidence and
timing. The client never reconnects implicitly, even after Connection: close.
"""
import argparse
from concurrent.futures import ThreadPoolExecutor, as_completed
from contextlib import contextmanager
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import sys
import tempfile
import time

from system import PLATFORMS, devices, digest, firmware
from qemu_platform import check, kernel_args, qemu_command

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "cluster"))
from bench import batch

INDEX = (Path(__file__).parent / "nginx/index.html").read_bytes()
BLOCKS = bytes(i % 251 for i in range(256 * 1024 + 37))
FATAL = (b"GLENDA:FAIL", b"linux-persona", b"native fault", b"Kernel panic",
         b"GLENDA:NATIVE EXIT status=1 ")
RECORD = re.compile(
    rb"native B2 seq=(\d+) pid=(\d+) tid=(\d+) handle=(\d+) op=(\d+) n=(\d+) "
    rb"fd=(\d+) business=(\d+) value=(0x[0-9a-f]+) blocked=(true|false)")
WAKE = re.compile(rb"native wake tid=(\d+) reply=(\d+) result=(-?\d+)")


class Guest:
    def __init__(self, proc, port, log, timeout):
        self.proc = proc
        self.port = port
        self.log = log
        self.timeout = timeout

    def read(self):
        out = self.log.read_bytes()
        for s in FATAL:
            check(s not in out, f"unexpected {s!r} in {self.log}")
        return out

    def wait(self, *needles):
        deadline = time.monotonic() + self.timeout
        while time.monotonic() < deadline:
            out = self.read()
            todo = [word for word in needles if word not in out]
            if not todo:
                return out
            check(self.proc.poll() is None, f"guest exited before {todo!r}, see {self.log}")
            time.sleep(0.05)
        raise TimeoutError(f"missing {todo!r} in {self.log}")

    def send(self, data):
        self.proc.stdin.write(data)
        self.proc.stdin.flush()

    @contextmanager
    def connect(self):
        c = http.client.HTTPConnection("127.0.0.1", self.port, timeout=self.timeout)
        # Disallow HTTPConnection.send() from ever opening a second socket.
        c.connect()
        c.auto_open = False
        original = c.sock
        try:
            yield c
            check(c.sock is original and original.fileno() >= 0, "keep-alive was lost")
        finally:
            c.close()


@contextmanager
def boot(arch, args, name, trace):
    log = args.report / f"{arch}-{name}.log"
    with tempfile.TemporaryDirectory(prefix=f"nginx-{arch}-") as tmp, log.open("wb") as out:
        with socket.socket() as selection:
            selection.bind(("127.0.0.1", 0))
            port = selection.getsockname()[1]
        network = f"user,id=net0,hostfwd=tcp:127.0.0.1:{port}-:8080"
        command = firmware(arch, args.image, Path(tmp), args.cpus) + devices(arch, None, network)
        command += kernel_args(verbose=trace)
        if args.pcap:
            path = log.with_suffix(".pcap")
            check("," not in str(path), "invalid capture path")
            command += ["-object", f"filter-dump,id=wire,netdev=net0,file={path}"]
        with subprocess.Popen(command, stdin=subprocess.PIPE, stdout=out,
                              stderr=subprocess.STDOUT) as process:
            guest = Guest(process, port, log, args.timeout)
            guest.machine = {flag[1:]: command[command.index(flag)+1]
                             for flag in ("-machine", "-cpu", "-accel", "-smp", "-m") if flag in command}
            try:
                lifecycle = args.mode == "lifecycle"
                master, worker = (2, 3) if lifecycle else (1, 2)
                guest.wait(b"GLENDA:SERVICE native-execution ready",
                           f"GLENDA:NATIVE machine={PLATFORMS[arch][0]} ".encode(),
                           b"interpreter=true", b'nginx/1.30.9', b'using the "epoll" event method',
                           f"GLENDA:FORK parent={master} child={worker} ".encode(),
                           f"GLENDA:THREAD started tid={worker + 2}".encode())
                if args.cpus > 1:
                    guest.wait(f"online={args.cpus} boot_hwid=".encode(), b"GLENDA:SMP")
                if not lifecycle and not args.stage:
                    guest.wait(b"Glenda native userspace", b"Buildroot ", b"BusyBox ",
                               b"Starting /usr/sbin/nginx", b"GLENDA:EXEC pid=1 ")
                yield guest
                guest.read()
            finally:
                if process.poll() is None:
                    process.terminate()
                    try:
                        process.wait(5)
                    except subprocess.TimeoutExpired:
                        process.kill()
                        process.wait()


def request(c, path="/index.html", expected=INDEX, span=None):
    headers = {}
    status = 404 if expected is None else 200
    if span:
        start, stop = span
        headers["Range"] = f"bytes={start}-{stop-1}"
        status = 206
    before = time.perf_counter_ns()
    c.request("GET", path, headers=headers)
    resp = c.getresponse()
    content = resp.read()
    elapsed = time.perf_counter_ns() - before
    check(resp.version == 11 and resp.status == status,
          f"{path} expected HTTP/1.1 {status}, got {resp.status}")
    check(resp.getheader("Server") == "nginx/1.30.9" and not resp.will_close,
          "wrong server or connection closed")
    check(resp.getheader("Content-Length") == str(len(content)), "inconsistent length")
    if span:
        check(resp.getheader("Content-Range") == f"bytes {start}-{stop-1}/{len(expected)}",
              "incorrect range header")
        expected = expected[start:stop]
    if expected is None:
        check(b"404 Not Found" in content, "missing Nginx diagnostic")
    else:
        check(content == expected, f"wrong content for {path} ({len(content)} bytes)")
    return {"path": path, "status": status, "bytes": len(content), "range": span,
            "sha256": hashlib.sha256(content).hexdigest(), "etag": resp.getheader("ETag"),
            "latency_us": elapsed // 1000}


def inspect(out, worker, sendfile):
    """Correlate the serial, one-request-at-a-time prefix with the guest trace."""
    log = []
    event = epoll = client = None
    jobs = []
    waiting = False
    action = 12 if sendfile else 9
    for line in out.splitlines():
        if m := WAKE.search(line):
            tid, _, value = map(int, m.groups())
            if tid == worker and waiting and value > 0:
                waiting = False
                if jobs and "notified" in jobs[-1]:
                    jobs[-1].setdefault("epoll", "resumed")
            continue
        m = RECORD.search(line)
        if not m:
            continue
        seq, pid, tid, handle, op, _, fd, err, value = (int(v, 0) for v in m.groups()[:9])
        if pid != worker:
            continue
        if (handle, op) == (8, 6) and tid == worker and fd == epoll:
            waiting = m[10] == b"true"
            if not err and value and jobs and "notified" in jobs[-1]:
                jobs[-1].setdefault("epoll", seq)
        if err:
            continue
        if (handle, op) == (8, 4):
            epoll = value
        if (handle, op) == (8, 10):
            event = value
        if (handle, op) == (9, 6):
            client = value
        if (handle, op) == (5, action) and tid != worker and value:
            jobs.append({"io": seq, "thread": tid, "bytes": value, "fd": fd,
                         "socket": client, "method": "sendfile" if sendfile else "pread"})
        if (jobs and (handle, op) == (5, 2) and tid == jobs[-1]["thread"]
                and fd == event and value == 8):
            jobs[-1]["notified"] = seq
        if (handle, op) == (5, 11) and tid == worker and value and fd == client:
            if jobs and "epoll" in jobs[-1]:
                jobs[-1].setdefault("writev", seq)
    for task in jobs:
        if "notified" in task and "epoll" in task and (sendfile or "writev" in task):
            log.append(task)
    check(event is not None and epoll is not None and client is not None, "missing handle trace")
    check(len({job["thread"] for job in log}) >= 2, "both AIO workers must complete real I/O")
    return {"worker": worker, "eventfd": event, "epoll": epoll, "tasks": log}


def lifecycle(guest, command):
    with guest.connect() as c:
        prior = request(c)
    guest.send(b"r")
    guest.wait(b"GLENDA:SIGNAL pid=2 tid=2 sig=10 sender=1", b"reopening logs")
    deadline = time.monotonic() + guest.timeout
    while not re.search(rb"\[notice\] 3#\d+: reopening logs", guest.read()):
        check(time.monotonic() < deadline, "worker did not reopen logs through control channel")
        time.sleep(0.025)
    guest.send(b"x3\n")
    guest.wait(b"GLENDA:PROCESS exit pid=3 status=137 wait=9",
               b"worker process 3 exited on signal 9", b"GLENDA:FORK parent=2 child=6 ",
               b"GLENDA:THREAD started tid=8")
    with guest.connect() as c:
        replacement = request(c, span=(11, 85))
    guest.send(command)
    out = guest.wait(b"GLENDA:PROCESS exit pid=6 status=0 wait=0",
                     b"worker process 6 exited with code 0",
                     b"GLENDA:PROCESS exit pid=2 status=0 wait=0",
                     b"Glenda supervisor collected=2 status=0",
                     b"GLENDA:NATIVE EXIT status=0 ")
    check(out.count(b"GLENDA:FORK parent=2 ") == 2, "unexpected worker restart")
    check(guest.proc.wait(guest.timeout) == 0, "QEMU shutdown")
    return {"before_kill": prior, "after_respawn": replacement, "wait": 9}


def execution(out, trace, cpus):
    # [first, end) is the set of B2 operations supplied by this user trap.
    groups = re.findall(rb"native dispatch cpu=(\d+) pid=2 tid=(\d+) from=(\d+) to=(\d+)", out)
    owners = {}
    for group in groups:
        cpu, tid, first, end = map(int, group)
        check(cpu < cpus and 0 < end - first <= 64, "invalid Native dispatch")
        for seq in range(first, end):
            check(seq not in owners, "duplicate Native dispatch")
            owners[seq] = (tid, cpu)
    for job in trace["tasks"]:
        owner = owners.get(job["io"])
        check(owner and owner[0] == job["thread"], "AIO operation without owning CPU")
        job["cpu"] = owner[1]
    active = sorted({cpu for tid, cpu in owners.values() if tid in (2, 3, 4)})
    check(len(active) >= 2, "Nginx worker and pool used only one CPU")
    trace["cpus"] = active


def exercise_http(guest, args):
    with guest.connect() as c:
        local = c.sock.getsockname()
        results = [request(c), request(c, "/"), request(c, span=(11, 85)),
                   request(c, "/missing", None), request(c)]
        check(c.sock.getsockname() == local, "client changed connection")
        check(results[0]["etag"] and results[0]["etag"] == results[4]["etag"],
              "file version changed between requests")
        # Inspect before the high-volume part to keep the diagnostic prefix bounded.
        trace = inspect(guest.read(), 2, args.sendfile)
        results.extend([request(c, "/blocks.bin", BLOCKS),
                        request(c, "/blocks.bin", BLOCKS, (65523, 131081))])
    with guest.connect() as c:
        results.append(request(c))
    out = guest.read()
    # The last sendfile byte can reach the client before the pool thread
    # signals eventfd. Retain the terminal handler in diagnostic evidence.
    queued = re.findall(rb'task #(\d+) added to thread pool "files"', out)
    if queued:
        deadline = time.monotonic() + guest.timeout
        while True:
            queued = re.findall(rb'task #(\d+) added to thread pool "files"', out)
            done = re.findall(rb'run completion handler for task #(\d+)(?=[\s,])', out)
            check(len(set(queued)) == len(queued), "duplicate task ID")
            if sorted(done) == sorted(queued):
                break
            check(time.monotonic() < deadline, f"queued {queued}, completed {done}")
            time.sleep(0.02)
            out = guest.read()
    check(out.count(b"GLENDA:FORK ") == 1 and out.count(b"GLENDA:THREAD started ") == 2 and
          b"GLENDA:PROCESS exit" not in out, "master, worker or pool changed during workload")
    if args.cpus > 1:
        execution(out, trace, args.cpus)
    return {"connection": local, "keepalive": results[:-1], "new_connection": results[-1],
            "trace": trace}


def bench(guest, args):
    asset = ("/blocks.bin", BLOCKS) if args.asset == "blocks" else ("/index.html", INDEX)

    with guest.connect() as c:
        for _ in range(5):
            request(c, *asset)
    result = batch(lambda _: guest.connect(), lambda c: request(c, *asset),
                   guest.timeout, args.concurrency, args.requests, False)
    check(guest.read().count(b"GLENDA:FORK ") == 1, "worker restarted during measurement")
    result.update(warmup_requests=5, path=asset[0], machine=guest.machine,
                  cache="5 warmup requests; residency unknown",
                  sample_us=sorted(row["latency_us"] for row in result["samples"]))
    return result


def provenance(arch, args):
    info = {"qemu": subprocess.check_output(qemu_command(arch)+["--version"], text=True).splitlines()[0]}
    if args.stage:
        files = args.stage / "usr/local/nginx"
        config = files / "conf/nginx.conf"
        settings, = re.findall(rb"^\s*sendfile\s+(on|off);", config.read_bytes(), re.M)
        check((settings == b"on") == args.sendfile, "wrong staged sendfile variant")
        for name, body in (("index.html", INDEX), ("blocks.bin", BLOCKS)):
            check((files/"html"/name).read_bytes() == body, "wrong staged body")
        info.update(config_sha256=digest(config), binary_sha256=digest(args.stage/arch/"init"),
                    interpreter_sha256=digest(args.stage/arch/"lib/ld-glenda.so.1"),
                    index_sha256=digest(files/"html/index.html"), index_bytes=len(INDEX),
                    blocks_sha256=digest(files/"html/blocks.bin"), blocks_bytes=len(BLOCKS))
    return info


def run(arch, args):
    result = {}
    if args.mode == "lifecycle":
        for name, command in [("quit", b"q"), ("term", b"t")]:
            with boot(arch, args, name, True) as guest:
                result[name] = lifecycle(guest, command)
            result[name]["log_sha256"] = digest(guest.log)
    else:
        with boot(arch, args, args.mode, args.mode == "http") as guest:
            result = exercise_http(guest, args) if args.mode == "http" else bench(guest, args)
        result["log_sha256"] = digest(guest.log)
    if args.mode == "bench":
        result.update(provenance(arch, args))
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image", type=Path)
    parser.add_argument("--report", type=Path, required=True)
    parser.add_argument("--cpus", type=int, default=1, choices=(1, 2, 4, 8))
    parser.add_argument("--arch", choices=PLATFORMS, action="append")
    parser.add_argument("--mode", choices=["http", "lifecycle", "bench"], default="http")
    parser.add_argument("--sendfile", action="store_true")
    parser.add_argument("--timeout", type=int, default=90)
    parser.add_argument("--jobs", type=int, default=4)
    parser.add_argument("--pcap", action="store_true")
    parser.add_argument("--stage", type=Path, help="direct Nginx staging tree used to assemble this ESP")
    parser.add_argument("--asset", choices=["index", "blocks"], default="index")
    parser.add_argument("--requests", type=int, default=50, help="per connection")
    parser.add_argument("--concurrency", type=int, default=1)
    args = parser.parse_args()
    if min(args.requests, args.concurrency, args.jobs, args.timeout) <= 0:
        parser.error("expected positive counts and timeout")
    targets = args.arch or list(PLATFORMS)
    args.report.mkdir(parents=True, exist_ok=True)
    report = {"revision": os.getenv("GLENDA_REVISION"), "simulation": True,
              "esp_sha256": digest(args.image), "mode": args.mode, "guest_cpus": args.cpus,
              "nginx": "1.30.9", "pool": 2, "sendfile_requested": args.sendfile,
              "boots": {}, "errors": {}}
    with ThreadPoolExecutor(args.jobs) as pool:
        jobs = {pool.submit(run, arch, args): arch for arch in dict.fromkeys(targets)}
        for j in as_completed(jobs):
            arch = jobs[j]
            try:
                report["boots"][arch] = j.result()
                print(arch, args.mode, "OK", flush=True)
            except (OSError, RuntimeError, subprocess.SubprocessError, http.client.HTTPException) as e:
                print(arch, str(e), file=sys.stderr, flush=True)
                report["errors"][arch] = str(e)
    check(report["esp_sha256"] == digest(args.image), "image changed during boot")
    (args.report / "report.json").write_text(json.dumps(report, indent=2, sort_keys=True)+"\n")
    if report["errors"]:
        raise SystemExit(1)


if __name__ == "__main__":
    main()
