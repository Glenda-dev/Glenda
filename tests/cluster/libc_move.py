"""Dedicated libc trial. The TCP streams carry progress and a split WAITALL receive."""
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
        one.sendall(b"abc")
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
        guests.wait_for({2: [b"GLENDA:HANDOFF B A-disconnected ext4", b"GLENDA:WEB released tcp="]})
        one.sendall(b"defghi")
        if b"GLENDA:LIBC S10 datagram zero peek queued" in a:
            one.shutdown(socket.SHUT_WR)
        guests.wait_for({2: [b"GLENDA:LIBC S10 waitall=3+6", b"GLENDA:LIBC offset 13+11+13",
                             b"GLENDA:LIBC C4 old wait acquired", b"GLENDA:LIBC C9 alias normal=2 semaphore=1+1",
                             b"GLENDA:LIBC C4 cancellation relocked", b"GLENDA:LIBC C8 master resumed",
                             b"GLENDA:LIBC C11 descriptor quota restored", b"GLENDA:LIBC new page and thread", b"GLENDA:LIBC complete"]})
        expect(one, b"c")
        b = guests.check(2)
        verify_input(a, b)
        waits = verify(a,b)
        if getattr(guests.opts, "web_shared_words", False):
            verify_shared_words(a, b)
        if (getattr(guests.opts, "web_shared_words", False) or b"S10 peek=3 pending" in a or b"C4 requeued 1 timeout 1 cancel 1 broadcast 2" in b
                or b"Port remote timeout and same batch" in a or b"C8 ppoll unblocked pending" in a):
            # Both the test-only libc and application must be identical across
            # profiles. Omit the ephemeral source port from the public record.
            root = guests.opts.web_root
            arches = [arch for arch in root.iterdir() if (arch/"init").is_file()]
            def digests(path):
                return {arch.name: hashlib.sha256((arch/path).read_bytes()).hexdigest() for arch in arches}
            return dict(source=source.returncode, proxy=proxy.returncode, waits=waits,
                        binaries=digests("init"), libc=digests("lib/ld-glenda.so.1"))
        return dict(source=source.returncode, proxy=proxy.returncode, socket=one.getsockname(),
                    waits=waits, binaries={arch.name:hashlib.sha256((arch / "init").read_bytes()).hexdigest()
                                          for arch in guests.opts.web_root.iterdir() if (arch / "init").is_file()})


def verify_signals(a, b):
    def check(log, expected):
        rows = []
        delivery = rb"GLENDA:SIGNAL pid=2 tid=2 sig=(\d+) sender=(\d+)\b"
        replay = rb"GLENDA:SIGNAL replay serial=([a-f0-9]{16})\b"
        events = list(re.finditer(delivery + b"|" + replay, log))
        if len(events) != 2 * len(expected):
            raise RuntimeError("signal receipt count")
        for sent, taken, (sig, sender, serial) in zip(events[::2], events[1::2], expected):
            if (sent[1] is None or taken[3] is None
                    or (int(sent[1]), int(sent[2]), int(taken[3], 16)) != (sig, sender, serial)):
                raise RuntimeError("signal order or receipt mismatch")
            rows.append(dict(signal=sig, sender=sender, serial=serial,
                             take_line=log.count(b"\n", 0, taken.start()) + 1))
        return rows

    before = check(a, [(12, 2, 1)])
    after = check(b, [(12, 2, 2), (23, 3, 3), (10, 3, 4), (10, 2, 5)])
    for log, keys in (
        (a, (b"GLENDA:SIGNAL replay serial=0000000000000001", b"C8 active checkpoint", b"C8 active deferred", b"C8 pending before suspend",
             b"GLENDA:WEB stopped pid=2 tid=2", b"GLENDA:WEB control node=1 stage=4 bytes=",
             b"C8 split sent", b"GLENDA:WEB control node=1 stage=5 bytes=")),
        (b, (b"GLENDA:WEB control node=2 stage=5 bytes=", b"GLENDA:SIGNAL replay serial=0000000000000002",
             b"C8 pending delivered", b"GLENDA:SIGNAL replay serial=0000000000000003", b"C8 split delivered",
             b"GLENDA:SIGNAL replay serial=0000000000000004", b"GLENDA:SIGNAL replay serial=0000000000000005",
             b"C8 master resumed")),
    ):
        if any(log.count(key) != 1 for key in keys) or any(log.index(x) >= log.index(y) for x, y in zip(keys, keys[1:])):
            raise RuntimeError("signal checkpoint order")
    return dict(source=before, destination=after, active_deferred=True)


def verify(a,b):
    if a.count(b"GLENDA:FORK ") != 1 or b"GLENDA:FORK " in b:
        raise RuntimeError("unexpected process")
    if re.search(rb"GLENDA:LIBC failure|GLENDA:WEB op=\S+ rejected|GLENDA:NGINX request .*? errno=13", a+b):
        raise RuntimeError("unresolved carrier request")
    waits = {}
    for tid in (3,5):
        held, = re.findall(rb"GLENDA:WEB held tid="+str(tid).encode()+rb" serial=(\d+) method=70 generation=1", b)
        routed, = re.findall(rb"GLENDA:WEB routed tid="+str(tid).encode()+rb" serial=(\d+) method=71 generation=2", b)
        target = b"46" if tid == 5 else b"49" if b"GLENDA:LIBC pipe saved 100 delivered 0" in a else b"47"
        epoch, = re.findall(rb"GLENDA:NGINX registered peer=1 tid="+str(tid).encode()+rb" epoch=(\d+) serial="+held+rb" target="+target+b" ",b)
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
    if b"C8 active checkpoint" in a:
        verify_signals(a, b)
    if re.findall(rb"GLENDA:SIGNAL pid=2 tid=2 sig=10 sender=(\d+)", b) != [b"3",b"2"]:
        raise RuntimeError("master signal delivery")
    if not re.search(rb"GLENDA:NGINX registered peer=2 tid=6 .*?target=46 method=1", b):
        raise RuntimeError("no new waiter on B")
    if b.count(b"GLENDA:LIBC C4 cancellation relocked")!=1 or b.count(b"GLENDA:LIBC C4 old wait acquired")!=1:
        raise RuntimeError("missing or duplicate cleanup")
    if b.count(b"h=8 op=10 errno=24")!=1:
        raise RuntimeError("missing eventfd quota denial")
    return waits


def verify_input(a, b):
    if a.count(b"GLENDA:LIBC S10 peek=3") != 1 or b"GLENDA:LIBC S10 waitall=" in a:
        raise RuntimeError("prefix not observed on source")
    flow, = re.findall(rb"GLENDA:WEB flow tcp=(\d+) object=(\d+) ", b)
    records = list(re.finditer(rb"GLENDA:WEB receive tcp=(\d+) object=(\d+) want=(\d+) peek=(true|false) received=(\d+)", b))
    messages = b"GLENDA:LIBC S10 datagram zero peek queued" in a
    size, rest = (b"12", b"9") if messages else (b"9", b"6")
    if any(m.groups()[:2] != flow for m in records) or [m.groups()[2:] for m in records] != [
        (size, b"true", b"3"), (size, b"false", b"3"), (rest, b"false", b"6")
    ]:
        raise RuntimeError("changed socket, reread prefix or missing suffix")
    if not (records[1].end() < b.index(b"GLENDA:WEB held tid=3 ") <
            b.index(b"GLENDA:WEB routed tid=3 ") < b.index(b"GLENDA:WEB released tcp=") <
            records[2].start() < b.index(b"GLENDA:LIBC S10 waitall=3+6")):
        raise RuntimeError("wrong WAITALL order")


def verify_messages(a, b):
    before = b"GLENDA:LIBC S10 datagram zero peek queued"
    after = b"GLENDA:LIBC S10 datagram consumed zero trunc=6 copied=3"
    short = b"GLENDA:LIBC S10 eof short=9 wanted=12"
    if (a.count(before) != 1 or before in b or after in a or b.count(after) != 1 or
            b.count(short) != 1 or short in a or not b.index(short) < b.index(after) < b.index(b"S10 waitall=3+6")):
        raise RuntimeError("datagram delivery or EOF missing")
    pair, = re.findall(rb"GLENDA:WEB dgram pair pid=3 left=(\d+) right=(\d+)", b)
    packets = list(re.finditer(rb"GLENDA:WEB dgram recv object=(\d+) size=(\d+) copied=(\d+) result=(\d+) peek=(true|false)", b))
    wanted = [(b"0", b"0", b"0", b"true"), (b"0", b"0", b"0", b"false"),
              (b"6", b"3", b"6", b"true"), (b"6", b"3", b"6", b"false")]
    if (pair[0] == pair[1] or [m.groups() for m in packets] != [(pair[1], *w) for w in wanted]
            or not packets[0].end() < b.index(b"GLENDA:WEB held tid=3 ") < b.index(short)
            < packets[1].start() < packets[3].end() < b.index(after)):
        raise RuntimeError("duplicate, lost or rebound datagram")
    flow, = re.findall(rb"GLENDA:WEB flow tcp=(\d+) object=(\d+) ", b)
    ends = re.findall(rb"GLENDA:WEB eof tcp=(\d+) object=(\d+) want=(\d+)", b)
    if ends != [(*flow, b"3"), (*flow, b"12")] or not b.index(b"received=6") < b.index(b"GLENDA:WEB eof tcp=") < b.index(short):
        raise RuntimeError("wrong EOF flow")
    return dict(packet_object=int(pair[1]), stream_object=int(flow[1]), copied=3, reported=6, short=9)


def verify_port(b):
    begin = b.index(b"GLENDA:LIBC offset 13+11+13")
    begin = max(begin, b.find(b"GLENDA:LIBC pipe 100+8092 then 5 eof"))
    marker = b"GLENDA:LIBC Port full cancel replay late-ack twice"
    end = b.index(marker)
    if b.count(marker) != 1 or not begin < end < b.index(b"GLENDA:LIBC new page and thread"):
        raise RuntimeError("missing two cancellation rounds")
    ids = re.findall(rb"GLENDA:NGINX registered peer=2 tid=3 epoch=(\d+) serial=(\d+) target=47 method=3", b[begin:end])
    if len(ids) != 2 or ids[0][0] != ids[1][0] or int(ids[0][1]) >= int(ids[1][1]):
        raise RuntimeError("duplicate or lost wait under cancellation")
    denied = re.findall(rb"GLENDA:NGINX request pid=3 tid=3 ticket=(\d+) h=47 op=3 errno=7\b", b[begin:end])
    settled = re.findall(rb"GLENDA:WEB settled ticket=(\d+) pid=3 tid=3 handle=47 op=3 fd=1 errno=7 value=0\b", b[begin:end])
    if denied != settled or len(denied) != 2 or denied[0] == denied[1]:
        raise RuntimeError("missing or unmatched Port full receipts")


def verify_pipe(a, b):
    markers = [
        (a, b"C9 second edge armed", b"pipe 100+4096+3996 full", b"S10 peek=3"),
        (b, b"offset 13+11+13", b"pipe 100+8092 then 5 eof", b"Port full cancel"),
    ]
    for log, prior, marker, after in markers:
        if log.count(marker) != 1 or not log.index(prior) < log.index(marker) < log.index(after):
            raise RuntimeError("pipe ordering")
    entry, = re.findall(rb"GLENDA:WEB pipe pid=3 read=(\d+) write=(\d+) object=(\d+)", b)
    reader, writer, obj = map(int, entry)
    if not 128 <= reader < 192 or not 128 <= writer < 192 or reader == writer or not obj:
        raise RuntimeError("invalid remote pipe")
    return dict(reader=reader, writer=writer, object=obj, before=8192, after=5)


def verify_claim(a, b, pipe=False):
    arm, done = ((b"pipe saved 100 delivered 0", b"pipe delivered 64+36 eof")
                 if pipe else (b"C9 armed claim", b"C9 batch=2 oneshot rearmed=1"))
    if a.count(arm) != 1 or done in a or b.count(done) != 1 or arm in b:
        raise RuntimeError("missing saved batch delivery")
    claim = rb" tid=3 serial=(\d+) batch=(\d+) take=(\d+)\b"
    hold, = re.finditer(rb"GLENDA:WEB claim hold" + claim, b)
    replay, = (m for m in re.finditer(rb"GLENDA:WEB claim replay" + claim, b) if m[1] == hold[1])
    if hold.groups() != replay.groups() or not all(map(int, hold.groups())):
        raise RuntimeError("changed claim")
    seq = b" tid=3 serial=" + hold[1]
    held = b.index(b"GLENDA:WEB held" + seq + b" method=70 generation=1")
    routed = b.index(b"GLENDA:WEB routed" + seq + b" method=71 generation=2")
    if not hold.end() < held < routed < replay.start() < b.index(done):
        raise RuntimeError("claim outside route handover")
    receipt = dict(serial=int(hold[1]), batch=int(hold[2]), take=int(hold[3]))
    if pipe:
        reqs = list(re.finditer(rb"GLENDA:WEB pipe read tid=3 serial=(\d+) object=(\d+) vectors=\[64 128 64\] count=256\b", b))
        if (len(reqs) != 2 or reqs[0][1] != hold[1] or reqs[0][2] != reqs[1][2]
                or int(reqs[1][1]) <= int(hold[1])
                or not reqs[0].end() < hold.start() < replay.end() < reqs[1].start() < b.index(done)):
            raise RuntimeError("duplicate consumption or changed pipe object")
        if (not a.index(b"S10 peek=3") < a.index(arm) < a.index(b"ready-to-stop node=1")
                or b.index(done) >= b.index(b"S10 waitall=3+6")):
            raise RuntimeError("misordered readv dispatch")
        receipt.update(object=int(reqs[0][2]), vectors=[64, 128, 64], delivered=[64, 36, 0],
                       eof_serial=int(reqs[1][1]))
    return receipt


def verify_transport(a, b, c, metadata):
    profiles = []
    for node, log in enumerate((a, b, c), 1):
        profile, = re.findall(rb"GLENDA:NODE online id=" + str(node).encode() + rb" [^\n]+ profile=([01])\b", log)
        if log.count(b"GLENDA:VECTORS verified node=%d profile=%d count=%d" %
                     (node, int(profile), 4+8*int(profile))) != 1:
            raise RuntimeError("missing profile evidence")
        for peer in {1, 2, 3} - {node}:
            if b"member node=%d peer=%d tls recovery=false" % (node, peer) not in log:
                raise RuntimeError("missing authenticated control link")
        profiles.append(int(profile))
    boot, = metadata["boots"]
    deployment = metadata["rxe"]["fresh"]
    if deployment["source_adapter_stopped"] is not True:
        raise RuntimeError("source adapter still alive")
    if len(set(profiles)) != 1 or [boot[str(i)]["profile"] for i in (1, 2, 3)] != profiles:
        raise RuntimeError("mixed transport profiles")
    totals = {key: 0 for key in ("send", "recv", "write", "read")}
    for node in (1, 2, 3):
        lanes = deployment["phases"]["before-stop"][str(node)]["lanes"]
        if set(lanes) != {f"{peer}.{n}" for peer in {1, 2, 3} - {node} for n in (0, 1)}:
            raise RuntimeError("missing QP")
        for name, lane in lanes.items():
            for key in totals:
                count = lane[key]
                if count < 0 or (not profiles[0] and count) or (
                        profiles[0] and (name.endswith(".1") or key in ("send", "recv")) and not count):
                    raise RuntimeError("wrong fabric activity")
                totals[key] += count
    return dict(profile=profiles[0], qp_totals=totals)


def verify_shared_words(a, b):
    """Use per-node order, never compare clocks on different hosts."""
    grants = []
    for node, log in enumerate((a, b), 1):
        pattern = rb"GLENDA:WEB shared node=(\d+) waiter=(\d+) control=(\d+) x=(\d+) y=(\d+)\b"
        grant, = re.finditer(pattern, log)
        owner, waiter, control, x, y = map(int, grant.groups())
        if (owner != node or log.count(b"GLENDA:WEB shared node=") != 1 or
                not 0 < waiter < 1 << 54 or control != 3 * (1 << 54) + waiter or
                not 0 < x < y < 256 << 20 or x % 4096 != 8 or y % 4096 != 12):
            raise RuntimeError("invalid shared Word grant")
        # Both kernel instances must have installed the two writable worker
        # mappings. The master checks the same pages after its own move.
        maps = re.findall(rb"GLENDA:WEB map node=%d pid=3 va=(0x[0-9a-f]+) bytes=4096 "
                          rb"access=3 offset=(\d+) shared=1\b" % node, log[:grant.start()])
        pages = sorted((int(va, 16), int(off)) for va, off in maps)
        if len(pages) != 2 or pages[0][0] >= pages[1][0] or [off for _, off in pages] != [x-8, y-12]:
            raise RuntimeError("shared Word mapping mismatch")
        grants.append((waiter, control, x, y, pages))
    if grants[0] != grants[1]:
        raise RuntimeError("different shared Word grants")

    wait = b"GLENDA:LIBC C4 shared wait X"
    resumed = b"GLENDA:LIBC C4 shared wait resumed"
    moved = b"GLENDA:LIBC C4 shared requeue=1 wake X=0 Y=1 then 0"
    master = b"GLENDA:LIBC C4 shared master 42 73 97"
    if (any(a.count(k) != 1 or k in b for k in (wait, resumed)) or
            any(b.count(k) != 1 or k in a for k in (moved, master)) or
            not a.index(wait) < a.index(b"GLENDA:WEB shared node=1") < a.index(resumed) <
            a.index(b"GLENDA:LIBC C3 alien EPERM") or
            not b.index(moved) < b.index(b"GLENDA:WEB pending tcp=") < b.index(master) <
            b.index(b"GLENDA:LIBC C8 master resumed")):
        raise RuntimeError("shared pthread or parent did not finish")

    pattern = rb"GLENDA:WEB shared result tid=(\d+) serial=(\d+) method=(\d+) address=(\d+) value=(\d+)\b"
    rows = list(re.finditer(pattern, b))
    if len(rows) != 5 or b.count(b"GLENDA:WEB shared result ") != 5 or b"GLENDA:WEB shared result " in a:
        raise RuntimeError("missing or duplicate shared result")
    operations = []
    for row in rows:
        tid, serial, method, address, result = map(int, row.groups())
        peer = 1 if tid == 3 else 2
        registration, = re.finditer(
            rb"GLENDA:NGINX registered peer=%d tid=%d epoch=%d serial=%d target=46 method=%d\b"
            % (peer, tid, (2 << 56) | 1, serial, method), b)
        if not (0 < serial < 1 << 54 and grant.end() < registration.start() < row.start()):
            raise RuntimeError("missing shared operation registration")
        operations.append((tid, serial, method, address, result))
    mover = [r for r in operations if r[0] == 4]
    if (len({r[1] for r in operations}) != 5 or
            [r[2:] for r in mover] != [(3, x, 1), (2, x, 0), (2, y, 1), (2, y, 0)] or
            (3, waiter, 1, x, 0) not in operations[3:] or
            max(r.end() for r in rows if r[1] == b"4") >= b.index(moved)):
        raise RuntimeError("wrong key, count, or original wait receipt")
    # A must acknowledge the prepared pair, the actual single-waiter commit,
    # both successful Wake RPCs and the original waiter's Woken response.
    # The waiting thread may consume its result before or after wake number two.
    decisions = list(re.finditer(
        rb"GLENDA:WEB shared pair control=(\d+) method=(\d+) phase=(\d+) progress=(\d+)\b", a))
    receipts = list(re.finditer(
        rb"GLENDA:WEB shared receipt control=(\d+) method=(\d+) serial=(\d+) value=(\d+)\b", a))
    if (a.count(b"GLENDA:WEB shared ") != 6 or b.count(b"GLENDA:WEB shared ") != 6 or
            [tuple(map(int, r.groups())) for r in decisions] != [(control, 72, 2, 0), (control, 73, 8, 1)] or
            len(receipts) != 3 or not a.index(b"GLENDA:WEB shared node=1") < decisions[0].start() <
            decisions[1].start() < receipts[0].start()):
        raise RuntimeError("missing prepare or commit at shared queue destination")
    replies = [tuple(map(int, r.groups())) for r in receipts]
    if (replies[0] != (control, 2, mover[2][1], 1) or
            sorted(replies[1:]) != [(control, 1, waiter, 3), (control, 2, mover[3][1], 0)] or
            receipts[replies.index((control, 1, waiter, 3))].end() >= a.index(resumed)):
        raise RuntimeError("unmatched remote Wake or transferred Word result")
    return dict(waiter=waiter, control=control, x=x, y=y, mover=[r[1] for r in mover],
                requeued=1, woken=[0, 1, 0], parent=[42, 73, 97])


def verify_masks(a, b, c, metadata):
    transport = verify_transport(a, b, c, metadata)
    signal = b"GLENDA:SIGNAL pid=3 tid=3 sig=12 sender=3"
    carried = b"GLENDA:LIBC C8 temporary mask carried"
    if carried in a or b.count(carried) != 1:
        raise RuntimeError("missing temporary mask readback")
    for log, entry, exit_mark in ((a, b"C3 complete", b"C9 second edge armed"),
                                   (b, carried, b"offset 13+11+13")):
        first, second = [m.start() for m in re.finditer(signal, log)]
        labels = [b"C8 ppoll unblocked pending", b"C8 pselect interrupted after register",
                  b"C8 timeout ready restored"]
        if any(log.count(label) != 1 for label in labels) or not (
                log.index(entry) < first < log.index(labels[0]) < second < log.index(labels[1])
                < log.index(labels[2]) < log.index(exit_mark)):
            raise RuntimeError("temporary mask signal or restoration order")
    grants = re.findall(rb"GLENDA:NGINX registered peer=([12]) tid=3 epoch=(\d+) serial=(\d+) target=47 method=([12])\b", b)
    if ([(int(p), int(m)) for p, _, _, m in grants] != [(1,2),(1,1),(1,2),(1,1),(2,2),(2,1),(2,2)]
            or len({epoch for _, epoch, _, _ in grants}) != 1):
        raise RuntimeError("masked wait registered twice or on wrong peer")
    ids = [int(op) for _, _, op, _ in grants]
    watches = re.findall(rb"GLENDA:WEB mixed peer=([12]) tid=3 serial=(\d+) method=([12]) fd=(\d+) logical=(\d+)\b", b)
    if (ids != sorted(set(ids)) or [(p, op, m) for p, op, m, _, _ in watches] !=
            [(p, op, m) for p, _, op, m in grants] or len({(fd, key) for _, _, _, fd, key in watches}) != 1
            or not (1 < int(watches[0][3]) < 128 and int(watches[0][4]) > 0)):
        raise RuntimeError("mixed descriptor changed")
    completed = re.findall(rb"GLENDA:WEB mixed-ready tid=3 serial=(\d+) sender=([12]) method=([12])\b", b)
    if completed != [(grants[i][2], b"1" if i < 3 else b"2", grants[i][3]) for i in (1,2,3,5,6)]:
        raise RuntimeError("lost wake or cancelled wait also delivered")
    serial = grants[3][2]
    if not (b.index(b"GLENDA:WEB held tid=3 serial=" + serial + b" method=70")
            < b.index(b"GLENDA:WEB routed tid=3 serial=" + serial + b" method=71")
            < b.index(b"GLENDA:WEB released tcp=")
            < b.index(b"GLENDA:WEB mixed-ready tid=3 serial=" + serial + b" sender=2 method=1")
            < b.index(b"GLENDA:LIBC S10 waitall=3+6") < b.index(carried)):
        raise RuntimeError("temporary mask handover order")
    return dict(**transport, waits=ids, moved=ids[3], interrupted=[ids[0],ids[4]],
                low_fd=int(watches[0][3]), logical=int(watches[0][4]))


def verify_take(a, b, c, metadata):
    transport = verify_transport(a, b, c, metadata)
    markers = (b"Port remote timeout and same batch", b"Port timeout pending wake replay once")
    for node, other, mark, first, last in (
        (a, b, markers[0], b"C3 complete", b"C9 second edge armed"),
        (b, a, markers[1], b"Port full cancel replay late-ack twice", b"new page and thread"),
    ):
        if mark in other or node.count(mark) != 1 or not node.index(first) < node.index(mark) < node.index(last):
            raise RuntimeError("wrong Take dispatch")
        attempts = re.findall(rb"GLENDA:NGINX request pid=3 tid=3 ticket=(\d+) h=131075 op=1 errno=(\d+)\b", node)
        settled = re.findall(rb"GLENDA:WEB settled ticket=(\d+) pid=3 tid=3 handle=131075 op=1 fd=1 errno=(\d+) value=0\b", node)
        if (attempts != settled or [code for ticket, code in attempts] != [b"8", b"8", b"10"]
                or len({ticket for ticket, code in attempts}) != 3):
            raise RuntimeError("unmatched Take timeout, retry or changed deadline")
    rows = list(re.finditer(rb"GLENDA:WEB take (timeout|ready|waiting|reissue peer=1) tid=3 serial=(\d+) take=(\d+)(?: batch=(\d+))?\r?$", b, re.M))
    races = []
    for peer, start, end in ((1, 0, b.index(b"GLENDA:WEB held tid=3 ")),
                             (2, b.index(b"Port full cancel replay late-ack twice"), b.index(markers[1]))):
        events = [row for row in rows if start < row.start() < end]
        business, = {row[2] for row in events}
        expired, = [r[3] for r in events if r[1] == b"timeout"]
        winner, = {r[3] for r in events if r[1] == b"ready"}
        batch, = {r[4] for r in events if r[4]}
        if not (0 < int(business) < int(expired) < int(winner) and int(batch) > 0):
            raise RuntimeError("invalid Take identifiers")
        expected = [(b"timeout", expired, None)]
        if events[0][1] == b"waiting":
            expected.insert(0, (b"waiting", expired, None))
        if peer == 2:
            expected.append((b"waiting", winner, None))
        expected.append((b"ready", winner, batch))
        if peer == 1:
            expected.append((b"reissue peer=1", winner, batch))
        expected.append((b"ready", winner, batch))
        if [(r[1], r[3], r[4]) for r in events] != expected:
            raise RuntimeError("changed Take outcome or batch")
        reg, = re.finditer(rb"GLENDA:NGINX registered peer=%d tid=3 epoch=\d+ serial=%s target=47 method=3\b" %
                           (peer, business), b)
        if not start < reg.start() < events[0].start():
            raise RuntimeError("missing original Ready")
        races.append(dict(peer=peer, ready=int(business), expired=int(expired), winner=int(winner),
                          batch=int(batch), receipts=len(events)))
    if (len(rows) != sum(r["receipts"] for r in races) or races[0]["batch"] >= races[1]["batch"]
            or races[0]["winner"] >= races[1]["ready"]):
        raise RuntimeError("reused Take identity or late event")
    return dict(**transport, races=races)


def verify_conditions(a, b, c, metadata):
    transport = verify_transport(a, b, c, metadata)
    pre = b"C4 timeout and cancel awaiting mutex"
    held = b"C4 broadcast awaiting mutex"
    summary = b"C4 requeued 1 timeout 1 cancel 1 broadcast 2"
    relocks = [b"C4 cancellation relocked", b"C4 timeout relocked",
               b"C4 old wait acquired", b"C4 broadcast relocked"]
    marks = [b"new page and thread", b"C4 follower waiting", b"C4 timer waiting", pre, held, *relocks, summary, b"C2 clean=1 destructors=2"]
    if any(m in a or b.count(m) != 1 for m in marks):
        raise RuntimeError("missing or repeated CV completion")
    for m in relocks:
        if not (b.index(marks[0]) < b.index(marks[1]) < b.index(marks[2]) < b.index(pre)
                < b.index(held) < b.index(m)
                < b.index(summary) < b.index(marks[-1])):
            raise RuntimeError("relock before release or after join")
    registrations = list(re.finditer(
        rb"GLENDA:NGINX registered peer=(\d+) tid=(\d+) epoch=(\d+) serial=(\d+) target=46 method=(\d+)\b", b))
    requeue, = [r for r in registrations if r[5] == b"3"]
    if ((requeue[1], requeue[2]) != (b"2", b"5") or not
            b.index(held) < requeue.start() < min(b.index(m) for m in relocks[2:])):
        raise RuntimeError("wrong requeue owner or ordering")
    held_at = b.index(b"GLENDA:WEB held tid=5 ")
    routed_at = b.index(b"GLENDA:WEB routed tid=5 ")
    if not (held_at < routed_at < b.index(b"GLENDA:WEB released tcp=") < b.index(marks[0])):
        raise RuntimeError("route outside evacuation")
    tickets = {}
    for tid, peer, start, end in (
        (4, 2, 0, held_at), (5, 1, 0, held_at),
        (6, 2, b.index(marks[2]), b.index(pre)), (7, 2, b.index(marks[1]), b.index(pre)),
    ):
        matches = [r for r in registrations if int(r[2]) == tid and r[5] == b"1" and start < r.start() < end]
        # After expiry the timer may already be blocking on the mutex
        # when the broadcaster observes that both waiters are relocking.
        if not matches or (tid != 6 and len(matches) != 1):
            raise RuntimeError("missing or repeated condition wait")
        wait = matches[0]
        if int(wait[1]) != peer or wait[3] != requeue[3]:
            raise RuntimeError("condition waiter on wrong node or epoch")
        tickets[tid] = [int(wait[3]), int(wait[4])]
    if (len(set(map(tuple, tickets.values()))) != 4 or
            any(not 0 < serial < int(requeue[4]) for epoch, serial in tickets.values())):
        raise RuntimeError("duplicate or late condition waiter")
    return dict(**transport, waiters=tickets, requeue=[int(requeue[3]), int(requeue[4])],
                broadcast=2, cancel=1, timeout=1, moved=1)


def verify_prefix(a, b, c, metadata):
    """Bind the two positive TCP reads and all pipe attempts to one handover."""
    verify_input(a, b)
    transport = verify_transport(a, b, c, metadata)
    for log, other, markers in (
        (a, b, [b"S10 peek=3 pending", b"prefix write 3996 pending", b"pipe saved 100 delivered 0"]),
        (b, a, [b"pipe delivered 64+36 eof", b"prefix write 4196+3996 then 1004 eof",
                b"S10 waitall=3+6", b"S10 peek delivered abc after waitall", b"offset 13+11+13"]),
    ):
        if (any(log.count(k) != 1 or k in other for k in markers)
                or any(log.index(x) >= log.index(y) for x,y in zip(markers, markers[1:]))):
            raise RuntimeError("changed prefix dispatch")
    pipes = re.findall(rb"GLENDA:WEB pipe pid=3 read=(\d+) write=(\d+) object=(\d+)", b)
    writes = list(re.finditer(rb"GLENDA:WEB pipe write tid=3 peer=(\d+) rpc=(\d+) object=(\d+) requested=(\d+) accepted=(\d+) errno=(\d+)\b", b))
    if (len(pipes) != 2 or len({p[2] for p in pipes}) != 2 or
        [(int(m[1]), int(m[4]), int(m[5]), int(m[6])) for m in writes] !=
        [(1,4196,4196,0), (1,4096,0,11), (1,5000,3996,0), (1,100,100,0), (2,1004,1004,0)]):
        raise RuntimeError("partial write or atomic boundary changed")
    ops = [int(m[2]) for m in writes[:4]]
    if not ops[0] or ops != sorted(set(ops)) or writes[4][2] != b"0":
        raise RuntimeError("duplicate pipe write or remote suffix")
    obj = [int(m[3]) for m in writes]
    if not obj[0] or obj != [obj[0]]*3 + [obj[3], obj[0]] or obj[0] == obj[3]:
        raise RuntimeError("writer changed")
    if not (b.index(b"want=9 peek=false received=3") < writes[0].start() and
            writes[2].end() < b.index(b"GLENDA:WEB claim hold tid=3 ") <
            b.index(b"GLENDA:WEB claim replay tid=3 ") < writes[4].start() <
            b.index(b"prefix write 4196+3996 then 1004 eof") <
            b.index(b"want=6 peek=false received=6") < b.index(b"S10 waitall=3+6")
            and b.index(b"GLENDA:WEB released tcp=") < writes[4].start()):
        raise RuntimeError("prefix completion outside handover")
    return dict(**transport, writer=obj[0], requested=5000, accepted=3996, suffix=1004,
                remote_ops=ops, local_suffix=True, peek=3, waitall=[3,6])


def verify_maps(a, b):
    import web_layout
    result = web_layout.verify(a, b, required=True)
    pages = re.findall(rb"GLENDA:WEB (un)?map-published tid=3 ticket=\d+ va=0x([0-9a-f]+) bytes=4096 ", a)
    offsets = [int(addr, 16) for _, addr in pages]
    reused = bool(result.get("replacements"))
    if (len(pages) != 5 or [flag for flag, _ in pages] != [b"", b"", b"", b"un", b""]
            or offsets[:4] != [offsets[0]+k*4096 for k in (0, 1, 2, 1)]
            or (offsets[4] != offsets[1] if reused else offsets[4] <= offsets[2])
            or a.count(b"maps same address fresh page") != int(reused)
            or a.count(b"maps neighbours intact") != 1
            or not b.index(b"maps joined sealed replaced") < b.index(b"maps after withdrawal")):
        raise RuntimeError("mapping replacement sequence")
    return dict(result, addresses=offsets)


def audit(folder, stack=False, tsd=False, stream=False, port=False, pipe=False, claim=False, maps=False, reuse=False, select=False, levels=False, mixed=False, pending=False, messages=False, pipe_claim=False, signals=False, prefix=False, conditions=False, take=False, masks=False, shared_words=False):
    """Replay the signed-product and application evidence without a guest."""
    pipe_claim |= prefix
    pending |= messages
    mixed |= pending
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
    extra = {}
    if signals:
        extra["signals"] = verify_signals(a, b)
        run = {k: run[k] for k in ("source", "proxy", "waits", "binaries")}
        port = True
    if prefix:
        extra["prefix"] = verify_prefix(a, b, c, metadata)
    if conditions:
        extra["conditions"] = verify_conditions(a, b, c, metadata)
        port = True
    if take:
        extra["take"] = verify_take(a, b, c, metadata)
        port = True
    if masks:
        extra["masks"] = verify_masks(a, b, c, metadata)
        port = True
    if shared_words:
        extra["shared_words"] = dict(**verify_transport(a, b, c, metadata), **verify_shared_words(a, b))
        port = True
    if prefix or conditions or take or masks or shared_words:
        for name in ("libc", "binaries"):
            if (set(run[name]) != {"x86_64", "aarch64", "riscv64", "loongarch64"}
                    or not all(re.fullmatch(r"[0-9a-f]{64}", h) for h in run[name].values())):
                raise RuntimeError("missing four-slice input hashes")
    if pipe_claim:
        extra["pipe_claim"] = verify_claim(a, b, pipe=True)
        if not prefix:
            extra["mapping"] = verify_maps(a, b)
        port = True
    if messages:
        extra["messages"] = verify_messages(a, b)
    if levels or mixed:
        first, after = b"Ready poll select duplicates timeout", b"Ready poll select stale fd"
        if (a.count(first) != 1 or b.count(after) != 1 or first in b or after in a
                or not a.index(first) < a.index(b"C9 reused number")
                or not b.index(b"Port full cancel") < b.index(after) < b.index(b"C9 old new")):
            raise RuntimeError("missing Ready vector results")
        notices = re.findall(rb"GLENDA:NGINX registered peer=([12]) tid=3 epoch=(\d+) serial=(\d+) target=47 method=([12])\b", b)
        source, target = ("1122121", "12112") if mixed else ("1122", "12")
        if pending:
            source += "1"
        expected = [(peer, method.encode()) for peer, seq in [(b"1", source), (b"2", target)] for method in seq]
        if ([(sender, method) for sender, _, _, method in notices] != expected
                or len({epoch for _, epoch, _, _ in notices}) != 1
                or [int(op) for _, _, op, _ in notices] != sorted({int(op) for _, _, op, _ in notices})):
            raise RuntimeError("wrong Ready publication or duplicate acceptance")
        extra["levels"] = [dict(peer=int(peer), serial=int(op), method=int(method))
                           for peer, _, op, method in notices]
        if mixed:
            before, after = b"GLENDA:LIBC Ready mixed before", b"GLENDA:LIBC Ready mixed after"
            if a.count(before) != 1 or b.count(after) != 1 or before in b or after in a:
                raise RuntimeError("missing mixed poll/select")
            rows = re.findall(rb"GLENDA:WEB mixed peer=([12]) tid=3 serial=(\d+) method=([12]) fd=(\d+) logical=(\d+)\b", b)
            identities = {int(fd): int(key) for _, _, _, fd, key in rows}
            if (len(identities) != 2 or len(set(identities.values())) != 2 or 1 not in identities
                    or not all(0 < key <= 0x7fffffff and 0 < fd < 128 for fd, key in identities.items())):
                raise RuntimeError("bad console or control identity")
            expected_rows = []
            for i, (peer, _, serial, method) in enumerate(notices[4:7] + notices[len(source):len(source)+3]):
                for fd in ([max(identities)] if i % 3 == 2 else sorted(identities)):
                    expected_rows.append((peer, serial, method, str(fd).encode(), str(identities[fd]).encode()))
            if pending:
                peer, epoch, serial, method = notices[7]
                if run["waits"]["3"] != [int(epoch), int(serial)]:
                    raise RuntimeError("different mixed waiter")
                fd = max(identities)
                expected_rows.append((peer, serial, method, str(fd).encode(), str(identities[fd]).encode()))
                marker = b"GLENDA:WEB mixed-ready tid=3 serial=" + serial + b" sender=2 method=1"
                if (b.count(marker) != 1 or not b.index(b"released tcp=") < b.index(marker)
                        < b.index(b"GLENDA:LIBC S10 waitall=3+6")):
                    raise RuntimeError("mixed waiter finished outside handover")
                extra["pending"] = int(serial)
            if sorted(rows) != sorted(expected_rows):
                raise RuntimeError("mixed waits changed identity or order")
            extra["mixed"] = identities
        select = True
    if select:
        orig, after = b"W3 select read=1 write=2 except=0", b"W3 pselect preserved EBADF"
        if (a.count(orig) != 1 or b.count(after) != 1 or orig in b or after in a
                or not a.index(orig) < a.index(b"C9 reused number")
                or not b.index(b"Port full cancel") < b.index(after) < b.index(b"C9 old new")):
            raise RuntimeError("missing select delivery")
        extra["select"] = True
        reuse = True
    if reuse:
        alias = b"GLENDA:LIBC C9 reused number alias ready twice"
        events = b"GLENDA:LIBC C9 old new rearmed cookies"
        if (a.count(alias) != 1 or alias in b or events in a or b.count(events) != 1 or
                b.count(b"GLENDA:LIBC C9 semaphore no new edge") != 1 or
                not a.index(alias) < a.index(b"C9 mixed armed" if pending else b"C9 armed claim") or
                not b.index(b"Port full cancel") < b.index(events) < b.index(b"new page and thread")):
            raise RuntimeError("descriptor reuse across handover")
        if not pending:
            held, done = b"GLENDA:LIBC fread saved 100 user 0", b"GLENDA:LIBC fread delivered 1+99"
            if (a.count(held) != 1 or b.count(done) != 1 or done in a or held in b
                    or not a.index(b"C9 armed claim") < a.index(held) < a.index(b"ready-to-stop node=1")
                    or not b.index(b"C9 batch=2") < b.index(done) < b.index(b"pipe 100+8092")):
                raise RuntimeError("stdio prefix delivery")
            extra["stdio"] = dict(saved=100, delivered=[1,99])
        extra["reuse"] = True
        maps = True
    if maps:
        extra["mapping"] = verify_maps(a, b)
        if pending:
            pipe = True
        else:
            claim = True
    if claim:
        extra["claim"] = verify_claim(a, b)
        pipe = True
    if pipe:
        extra["pipe"] = verify_pipe(a, b)
        port = True
    if port:
        verify_port(b)
        stream = True
    if stream:
        verify_input(a, b)
        tsd = True
    if stack or tsd:
        key = b"GLENDA:LIBC stack25 tls fenv atomic2048"
        if key in a or b.count(key) != 1 or b.index(key) >= b.index(b"GLENDA:LIBC C3 reentry"):
            raise RuntimeError("stack, TLS alias, fenv and shared atomic checks missing")
    if tsd:
        for log, markers in (
            (a, [b"GLENDA:LIBC P17 master 192", b"GLENDA:LIBC P17 worker 192",
                 b"GLENDA:LIBC C3 lock"]),
            (b, [b"GLENDA:WEB libc saved pipe and pending word" if pipe_claim else b"GLENDA:WEB libc pending ready and word", b"GLENDA:WEB pending tcp=",
                 b"GLENDA:LIBC new page and thread", b"GLENDA:LIBC C4 cancellation relocked",
                 b"GLENDA:LIBC C2 clean=1 destructors=2", b"GLENDA:LIBC C8 master resumed"])):
            pos = [log.index(key) for key in markers]
            if pos != sorted(pos) or any(log.count(key) != 1 for key in markers):
                raise RuntimeError("limit, registration, or cleanup proof inconsistent")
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
                lines=positions, run=run, **extra, sha256={n: hashlib.sha256(data).hexdigest() for n,data in raw.items()})


if __name__ == "__main__":
    import argparse
    import json
    from pathlib import Path

    parser = argparse.ArgumentParser(description="Audit complete distributed libc-move trials")
    parser.add_argument("folders", nargs="+", type=Path)
    parser.add_argument("--matrix", action="store_true")
    parser.add_argument("--both-profiles", action="store_true", help="pair --prefix, --conditions, --take, --masks or --shared-words trials using identical root executables and kernels")
    parser.add_argument("--stack", action="store_true", help="require deep stack and TLS alias test")
    parser.add_argument("--tsd", action="store_true", help="require deep stack, P17, two pending waits and TSD exit")
    parser.add_argument("--stream", action="store_true", help="require PEEK and WAITALL across source removal")
    parser.add_argument("--shared-words", action="store_true", help="verify split shared Word requeue and delivery")
    parser.add_argument("--port", action="store_true", help="require additional wait saturation and cancellation")
    parser.add_argument("--pipe", action="store_true", help="require transferred pipe data and EOF")
    parser.add_argument("--claim", action="store_true", help="require W6 claim and exact replay across 70/71")
    parser.add_argument("--maps", action="store_true", help="also check both layout journals and affected pages")
    parser.add_argument("--remap", action="store_true", help="require same-VA replacement and both delayed 60/61 proofs")
    parser.add_argument("--reuse", action="store_true", help="also check aliases, reused numbers and rearming")
    parser.add_argument("--select", action="store_true", help="include W3 counts and invalid descriptor handling")
    parser.add_argument("--signals", action="store_true", help="require signal serials across evacuation and active handler deferral")
    parser.add_argument("--masks", action="store_true", help="require masked ppoll and pselect across transfer")
    parser.add_argument("--take", action="store_true", help="require remote and local Take timeout and replay")
    parser.add_argument("--conditions", action="store_true", help="require private CV requeue, timeout and cancel")
    parser.add_argument("--prefix", action="store_true", help="require retained PEEK, WAITALL and partial write across withdrawal")
    parser.add_argument("--pipe-claim", action="store_true", help="verify saved Pipe.read result before readv writes 64+36")
    parser.add_argument("--messages", action="store_true", help="verify original packet queue, truncation and WAITALL short EOF")
    parser.add_argument("--mixed-pending", action="store_true", help="verify transfer of pending TCP/control poll instead of claimed W6")
    parser.add_argument("--mixed", action="store_true", help="verify low and high identities before and after evacuation")
    parser.add_argument("--levels", action="store_true", help="include nonzero timeout Ready.1 and Ready.2")
    options = parser.parse_args()
    reports = [audit(d, options.stack, options.tsd, options.stream, options.port,
                     options.pipe, options.claim, options.maps or options.remap, options.reuse, options.select, options.levels, options.mixed, options.mixed_pending, options.messages, options.pipe_claim, options.signals, options.prefix, options.conditions, options.take, options.masks, options.shared_words) for d in options.folders]
    if options.remap and any(len(r["mapping"].get("replacements", [])) != 1 for r in reports):
        raise RuntimeError("one complete same-address remap required per trial")
    if options.both_profiles:
        fields = [k for k in ("prefix", "conditions", "take", "masks", "shared_words") if getattr(options, k)]
        if len(fields) != 1:
            parser.error("--both-profiles requires exactly one of --prefix, --conditions, --take, --masks or --shared-words")
        field, = fields
        for arch in {r["arch"] for r in reports}:
            pair = [r for r in reports if r["arch"] == arch]
            if len(pair) != 2 or {r[field]["profile"] for r in pair} != {0, 1}:
                raise RuntimeError("missing profile pair")
            first, second = pair
            if (first["kernel"] != second["kernel"] or
                    any(first["run"][k] != second["run"][k] for k in ("libc", "binaries"))):
                raise RuntimeError("profile builds differ")
    if options.matrix:
        arches = {"x86_64", "aarch64", "riscv64", "loongarch64"}
        if len(reports) != (8 if options.both_profiles else 4) or {r["arch"] for r in reports} != arches:
            raise RuntimeError("four distinct ISAs required")
        if (options.prefix or options.conditions or options.take or options.masks or options.shared_words) and len({(r["kernel"], r["qemu"]) for r in reports}) != 1:
            raise RuntimeError("different kernel or emulator across profile cases")
        if (options.prefix or options.conditions or options.take or options.masks or options.shared_words) and any(r["run"]["libc"] != reports[0]["run"]["libc"] for r in reports):
            raise RuntimeError("different runtime")
        if any(r["run"]["binaries"] != reports[0]["run"]["binaries"] for r in reports):
            raise RuntimeError("different root executable")
    print(json.dumps(reports, indent=2, sort_keys=True))
