"""Dedicated libc trial. The TCP streams carry only progress and withdrawal synchronization."""
import hashlib
import re
import socket


def expect(sock, data):
    while data:
        part = sock.recv(len(data))
        if not part or not data.startswith(part):
            raise RuntimeError("libc probe byte mismatch")
        data = data[len(part):]


def exercise(guests, fabric):
    before = {
        1: [b"GLENDA:LIBC early wait", b"GLENDA:LIBC C3 lock", b"GLENDA:LIBC C3 alien EPERM", b"GLENDA:LIBC C3 complete", b"GLENDA:LIBC C9 second edge armed"],
        2: [b"GLENDA:LIBC C3 reentry EDEADLK", b"GLENDA:LIBC C3 unlocked"],
    }
    guests.wait_for(before)
    def connect():
        return socket.create_connection(("10.65.0.3", 8080), timeout=guests.opts.timeout)
    with connect() as one:
        expect(one, b"a"*65536)
        with connect() as two:
            expect(two, b"b"*65537)
        guards = {
            1:[b"GLENDA:WEB ready-to-stop node=1", b"GLENDA:HANDOFF A COMMIT old-flush=denied"],
            2:[b"GLENDA:WEB pending tcp=", b"GLENDA:HANDOFF B active mount=8 volume=42",
               b"GLENDA:WEB moved node=2 tid=2 run=2"],
            3:[b"GLENDA:HANDOFF C writer=B volume=42 mount=8"],
        }
        guests.wait_for(guards)
        a = guests.check(1)
        source, proxy = guests.live[1], fabric.nic.vms[1]
        guests.withdraw(guards, fabric)
        if source.poll() is None or proxy.poll() is None:
            raise RuntimeError("source still running")
        guests.wait_for({2: [b"GLENDA:HANDOFF B A-disconnected ext4", b"GLENDA:LIBC offset 13+11+13",
                             b"GLENDA:LIBC C4 old wait acquired", b"GLENDA:LIBC C9 alias normal=2 semaphore=1+1",
                             b"GLENDA:LIBC C4 cancellation relocked", b"GLENDA:LIBC C8 master resumed",
                             b"GLENDA:LIBC C11 descriptor quota restored", b"GLENDA:LIBC new page and thread", b"GLENDA:LIBC complete"]})
        expect(one, b"c")
        b = guests.check(2)
        waits = verify(a,b)
        return dict(source=source.returncode, proxy=proxy.returncode, socket=one.getsockname(),
                    waits=waits, binaries={arch.name:hashlib.sha256((arch / "init").read_bytes()).hexdigest()
                                          for arch in guests.opts.web_root.iterdir() if (arch / "init").is_file()})


def verify(a,b):
    if a.count(b"GLENDA:FORK ") != 1 or b"GLENDA:FORK " in b:
        raise RuntimeError("unexpected process")
    if re.search(rb"GLENDA:LIBC failure|GLENDA:WEB op=\S+ rejected|GLENDA:NGINX request .*? errno=13", a+b):
        raise RuntimeError("unresolved carrier request")
    waits = {}
    for tid in (3,5):
        held, = re.findall(rb"GLENDA:WEB held tid="+str(tid).encode()+rb" serial=(\d+) method=70 generation=1", b)
        routed, = re.findall(rb"GLENDA:WEB routed tid="+str(tid).encode()+rb" serial=(\d+) method=71 generation=2", b)
        epoch, = re.findall(rb"GLENDA:NGINX registered peer=1 tid="+str(tid).encode()+rb" epoch=(\d+) serial="+held+rb" target=(?:46|47) ",b)
        if held != routed:
            raise RuntimeError("different waiter")
        waits[tid] = [int(epoch),int(held)]
    reads = re.findall(rb"GLENDA:NGINX F1 pid=3 tid=3 fd=(\d+) object=(\d+) inode=(\d+) offset=(\d+) bytes=(\d+) errno=0", b)
    if (len(reads)!=3 or len({r[1:3] for r in reads})!=1 or reads[0][0]!=reads[2][0]
            or reads[0][0]==reads[1][0] or [r[3:] for r in reads]!=[(b"0",b"13"),(b"13",b"11"),(b"24",b"13")]):
        raise RuntimeError("shared sequential reads")
    for trace, order in (
            (a, ("C3 lock","early wait","C3 alien EPERM","C3 complete")),
            (b, ("C3 reentry EDEADLK","C3 unlocked","offset 13+11+13","new page and thread","C9 alias normal=2 semaphore=1+1","C11 descriptor quota restored","complete"))):
        keys=[b"GLENDA:LIBC "+label.encode() for label in order]
        positions=[trace.index(k) for k in keys]
        if any(trace.count(k)!=1 for k in keys) or positions!=sorted(positions):
            raise RuntimeError("libc order")
    if not b.index(b"GLENDA:HANDOFF B A-disconnected ext4") < b.index(b"GLENDA:WEB released tcp=") < b.index(b"GLENDA:LIBC offset "):
        raise RuntimeError("old connection released early")
    if re.findall(rb"GLENDA:SIGNAL pid=2 tid=2 sig=10 sender=(\d+)", b) != [b"3",b"2"]:
        raise RuntimeError("master signal delivery")
    if not re.search(rb"GLENDA:NGINX registered peer=2 tid=6 .*?target=46 method=1", b):
        raise RuntimeError("no new waiter on B")
    if b.count(b"GLENDA:LIBC C4 cancellation relocked")!=1 or b.count(b"GLENDA:LIBC C4 old wait acquired")!=1:
        raise RuntimeError("missing or duplicate cleanup")
    if b.count(b"h=8 op=10 errno=24")!=1:
        raise RuntimeError("missing eventfd quota denial")
    return waits


def audit(folder, stack=False):
    """Replay the signed-product and application evidence without a guest."""
    import json

    metadata = json.loads((folder / "membership.json").read_bytes())
    run = metadata["libc_move"]
    if metadata["workload"] != "nginx" or "nginx" in metadata:
        raise RuntimeError("libc trial expected")
    names = ["membership.json", "e2fsck.log"]
    names.extend(f"{prefix}fresh-{i}.log" for i in range(1, 4) for prefix in ("", "build-"))
    raw = {n: (folder / n).read_bytes() for n in names}
    builds = []
    for i in range(1, 4):
        build, = re.findall(rb"4 ISA\(s\), kernel FatELF SHA-256 ([0-9a-f]{64})", raw[f"build-fresh-{i}.log"])
        builds.append(build.decode())
    if len(set(builds)) != 1:
        raise RuntimeError("kernel changed during test")
    a, b, c = (raw[f"fresh-{i}.log"] for i in range(1, 4))
    if b"GLENDA:HANDOFF C writer=B volume=42 mount=8" not in c or b"Pass 5:" not in raw["e2fsck.log"]:
        raise RuntimeError("missing storage evidence")
    if b"GLENDA:WEB ready-to-stop node=1" not in a or b"GLENDA:LIBC C9 second edge armed" not in a:
        raise RuntimeError("source proof missing")
    if {str(k): v for k, v in verify(a, b).items()} != run["waits"]:
        raise RuntimeError("different original wait")
    if stack:
        key = b"GLENDA:LIBC stack25 tls fenv atomic2048"
        if key in a or b.count(key) != 1 or b.index(key) >= b.index(b"GLENDA:LIBC C3 reentry"):
            raise RuntimeError("stack, TLS alias, fenv and shared atomic checks missing")
    if run["source"] is None or run["proxy"] is None:
        raise RuntimeError("shutdown incomplete")
    pattern = rb"GLENDA:WEB plan node=[12] app=([a-f0-9]{32}) manager=(\d+) target=(\d+) build=([a-f0-9]{64}) .*?digest=([a-f0-9]{64})"
    plan, = re.findall(pattern, a)
    if [plan] != re.findall(pattern, b):
        raise RuntimeError("plan changed")
    controls = rb"GLENDA:WEB control node=[12] stage=([45]) digest=([a-f0-9]{64})"
    stages = re.findall(controls, b)
    if [k for k, _ in stages] != [b"4", b"5"] or stages != re.findall(controls, a):
        raise RuntimeError("control records changed")
    positions = {}
    for node, log in (("A", a), ("B", b)):
        positions[node] = {line.split(b"GLENDA:LIBC ")[1].decode().strip(): i
                           for i, line in enumerate(log.splitlines(), 1) if b"GLENDA:LIBC " in line}
    return dict(arch=metadata["arch"], qemu=metadata["qemu"], trial=folder.name,
                kernel=builds[0], esp=metadata["esp"]["fresh"], app=plan[0].decode(),
                manager=int(plan[1]), target=int(plan[2]), build=plan[3].decode(),
                plan=plan[4].decode(), control={k.decode():v.decode() for k,v in stages},
                lines=positions, run=run, sha256={n: hashlib.sha256(data).hexdigest() for n,data in raw.items()})


if __name__ == "__main__":
    import argparse
    import json
    from pathlib import Path

    parser = argparse.ArgumentParser(description="Audit complete distributed libc-move trials")
    parser.add_argument("folders", nargs="+", type=Path)
    parser.add_argument("--matrix", action="store_true")
    parser.add_argument("--stack", action="store_true", help="require deep stack and TLS alias test")
    options = parser.parse_args()
    reports = [audit(d, options.stack) for d in options.folders]
    if options.matrix:
        arches = {"x86_64", "aarch64", "riscv64", "loongarch64"}
        if len(reports) != 4 or {r["arch"] for r in reports} != arches:
            raise RuntimeError("four distinct ISAs required")
        if any(r["run"]["binaries"] != reports[0]["run"]["binaries"] for r in reports):
            raise RuntimeError("different root executable")
    print(json.dumps(reports, indent=2, sort_keys=True))
