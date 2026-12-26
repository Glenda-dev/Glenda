"""Only the HTTP client and fixture installation run on the host."""
import hashlib
import http.client
from pathlib import Path
import re
import shutil
import sys
import time
from contextlib import contextmanager

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "native"))
from http_check import BLOCKS, INDEX, request
from web_trace import check as check_trace


def install(opts, root, platforms):
    # Deliberately omit the docroot here. A target which opens these paths
    # locally cannot unknowingly pass the distributed storage test.
    source = opts.web_root
    for abi in platforms:
        prefix = root / abi
        dest = prefix / ("usr/bin/libc-move" if opts.web_libc else "usr/sbin/nginx")
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source / abi / "init", dest)
        shutil.copytree(source / abi / "lib", prefix / "lib", dirs_exist_ok=True)
    for name in ("etc/glenda/listeners", "usr/local/nginx/conf/nginx.conf", "usr/local/nginx/logs/.keep"):
        dest = root / name
        dest.parent.mkdir(parents=True,exist_ok=True)
        shutil.copyfile(source / name, dest)
    (root / "etc/glenda/application").write_bytes(b"nginx-v1\n")
    if opts.web_libc:
        (root / "etc/glenda/web-libc").write_bytes(b"libc-move-v1\n")
    if opts.web:
        (root / "etc/glenda/web-move").write_bytes(bytes([opts.web]))


def provision(opts, files):
    docroot = opts.web_root / "usr/local/nginx/html"
    html = files / "html"
    html.mkdir()
    for name, data in (("index.html", INDEX), ("blocks.bin", BLOCKS)):
        src = docroot / name
        if src.read_bytes() != data:
            raise ValueError("unexpected reference input: " + name)
        shutil.copyfile(src, html / name)


@contextmanager
def connection(timeout):
    c = http.client.HTTPConnection("10.65.0.3", 8080, timeout=timeout)
    c.auto_open = False
    c.connect()
    try:
        yield c
    finally:
        c.close()


def settled(guests, expected, sendfile, withdrawn):
    # C can deliver a TCP prefix before B receives the F12 receipt, and
    # before the event loop dispatches the final application completion.
    end = time.monotonic() + guests.opts.timeout
    method = b"12" if sendfile else b"9"
    while True:
        a = guests.logs[1].read_bytes() if withdrawn else guests.check(1)
        b = guests.check(2)
        guests.check(3)
        rows = re.findall(rb"GLENDA:NGINX F"+method+rb" pid=3 tid=([45]) .*?bytes=(\d+).*?errno=0\b", b)
        total = sum(int(n) for _, n in rows)
        events = a + b"\n" + b if withdrawn else a
        queued = re.findall(rb'3#3: task #(\d+) added to thread pool "files"', events)
        done = re.findall(rb"3#3: run completion handler for task #(\d+)\b", events)
        if total > expected or len(set(queued)) != len(queued) or len(set(done)) != len(done):
            raise RuntimeError("duplicate file progress or task handler")
        pending = set(queued) ^ set(done)
        # A normal non-debug diagnostic fixture has no task log. The
        # distributed acceptance runs require the actual task sequence.
        complete = len(queued) >= len(rows) or not guests.opts.web and not queued
        if total == expected and complete and not pending:
            return a, b, rows, total
        if time.monotonic() >= end:
            raise RuntimeError(f"pending tasks {pending}, provider bytes {total}/{expected}")
        time.sleep(.05)


def exercise(guests, fabric=None):
    opts = guests.opts
    sendfile = b"sendfile on;" in (opts.web_root / "usr/local/nginx/conf/nginx.conf").read_bytes()
    guests.wait_for({
        1:[b"GLENDA:WEB prepared pid=2 interpreter=true stopped=false",
           b"GLENDA:FORK parent=2 child=3", b"GLENDA:THREAD started tid=4", b"GLENDA:THREAD started tid=5"],
        2:[b"GLENDA:NGINX provider node=2 volume=3 stream=3", b"GLENDA:WEB prepared pid=2 interpreter=true stopped=true"]
    })
    if opts.web:
        guests.wait_for({i:[f"GLENDA:WEB concurrent node={i}".encode()] for i in (1,2)})
    if opts.web==12:
        return evacuate(guests, fabric, sendfile)
    with connection(opts.timeout) as c:
        old = c.sock.getsockname()
        records = []
        for path, data, span in [("/index.html", INDEX, None), ("/", INDEX, None),
                                  ("/index.html", INDEX, (11,85)), ("/missing", None, None),
                                  ("/blocks.bin", BLOCKS, None), ("/blocks.bin", BLOCKS, (65523,131081)),
                                  ("/index.html", INDEX, None)]:
            records.append(request(c,path,data,span))
            if c.sock is None or c.sock.getsockname()!=old:
                raise RuntimeError("HTTP connection changed")
            print("Nginx",old,path,records[-1]["bytes"],flush=True)
    with connection(opts.timeout) as c:
        new = c.sock.getsockname()
        records.append(request(c))
    if old==new or records[0]["etag"]!=records[-1]["etag"] or not records[0]["etag"]:
        raise RuntimeError("connection or file identity mismatch")
    expected = sum(r["bytes"] for r in records if r["status"] != 404)
    a, b, transfers, total = settled(guests, expected, sendfile, False)
    if a.count(b"GLENDA:FORK ")!=1 or b"GLENDA:PROCESS exit" in a or b"GLENDA:FORK " in b:
        raise RuntimeError("unexpected worker replacement")
    return dict(old=old,new=new,requests=records,sendfile=sendfile,prefix=total,
                execution=check_trace(a,b,sendfile,False) if opts.web else None,
                tasks=len(transfers),threads=sorted({int(t) for t,_ in transfers}),
                blocks_sha256=hashlib.sha256(BLOCKS).hexdigest())


def evacuate(guests, fabric, sendfile):
    import evacuation
    import json

    events = []
    opts = guests.opts
    trace = opts.report / (guests.phase + "-evacuation.jsonl")

    def emit(event):
        events.append(event)
        with trace.open("a") as f:
            print(json.dumps(event, sort_keys=True), file=f)

    def barrier(event):
        before = {
            1: [b"GLENDA:WEB ready-to-stop node=1", b"GLENDA:HANDOFF A COMMIT old-flush=denied"],
            2: [b"GLENDA:WEB pending tcp=", b"GLENDA:HANDOFF B active mount=8 volume=42",
                b"GLENDA:WEB moved node=2 tid=2 run=2"],
            3: [b"GLENDA:HANDOFF C writer=B volume=42 mount=8"],
        }
        guests.wait_for(before)
        source = guests.live[1]
        adapter = fabric.nic.vms[1] if fabric else source
        if adapter.poll() is not None:
            raise RuntimeError("adapter exited before withdrawal")
        a, b = guests.check(1), guests.check(2)
        if b"GLENDA:WEB released tcp=" in b or a.count(b"GLENDA:FORK ") != 1:
            raise RuntimeError("early release or replacement process")
        pending = re.search(rb"GLENDA:WEB pending tcp=(\d+) submitted=(\d+) concurrent=closed", b)
        if not pending or not 4096 <= int(pending[2]) < len(BLOCKS):
            raise RuntimeError("pending response not proved")
        original = pending[1]
        flow = re.search(rb"GLENDA:WEB flow tcp=" + original + rb" object=(\d+) credit=", b)
        if not flow or event["remaining"] != len(BLOCKS)-4096:
            raise RuntimeError("unmatched client and socket prefix")
        guests.withdraw(before, fabric)
        stop_ns = time.monotonic_ns()
        if source.poll() is None or 1 in guests.live:
            raise RuntimeError("source still running")
        if adapter.poll() is None or fabric and 1 in fabric.nic.vms:
            raise RuntimeError("source adapter still running")
        guests.wait_for({2:[b"GLENDA:HANDOFF B A-disconnected ext4", b"GLENDA:WEB released tcp=" +
                        original + b" object=" + flow[1] + b" submitted=" + pending[2] + b" peer=A-disconnected"]})
        guests.check(3)
        return dict(run=event["run"], stage="A_off", guest_stopped=True,
                    source_pid=source.pid, source_status=source.returncode,
                    source_stop_ns=stop_ns, proxy_stopped=True,
                    proxy_kind="rxe" if fabric else "in-guest",
                    proxy_pid=adapter.pid, proxy_status=adapter.returncode, B_active=True,
                    C_active=True, original_pending=True,
                    socket_object=[int(original), int(flow[1])],
                    submitted=int(pending[2]), evidence=[str(guests.logs[i]) for i in (1,2,3)])

    evacuation.exercise("10.65.0.3", 8080, barrier, emit,
                        timeout=opts.timeout, sendfile=sendfile)
    expected = sum(row["length"] for row in events if row["stage"] == "response")
    a, b, transfers, total = settled(guests, expected, sendfile, True)
    if b"GLENDA:FORK " in b or b"GLENDA:PROCESS exit" in a+b:
        raise RuntimeError("process continuity failed")
    if total != expected or len(re.findall(rb"GLENDA:NGINX accept pid=3 tid=3", b)) != 3:
        raise RuntimeError(f"continuity mismatch {total} != {expected} or socket count changed")
    return dict(tasks=len(transfers), threads=sorted({int(t) for t,_ in transfers}),
                sendfile=sendfile, prefix=total, events=events,
                execution=check_trace(a,b,sendfile,True),
                trace=str(trace), blocks_sha256=hashlib.sha256(BLOCKS).hexdigest())


def measure(guests, result):
    """Reuse the acceptance client and provider fence after the last verified request."""
    import bench
    bench.measure(guests, result, connection, request, INDEX, settled)
