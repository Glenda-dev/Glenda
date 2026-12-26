"""Correlate native Nginx task IDs with application and provider sequences.

A and B have independent clocks. Every line below is local to its own log.
The controlled queue and completion path are the cross-node ordering edges.
"""
import re


def check(a, b, sendfile, evacuating):
    lines = {1: a.splitlines(), 2: b.splitlines()}

    def one(node, pattern):
        rows = re.findall(pattern, a if node == 1 else b)
        if len(rows) != 1:
            raise RuntimeError(f"expected one {pattern!r} observation at {node}")
        return rows[0]

    plan = rb"GLENDA:WEB plan node=[12] app=([0-9a-f]{32}) manager=(\d+) target=(\d+) build=([0-9a-f]{64}) .*?digest=([0-9a-f]{64})"
    image = one(1, plan)
    if image != one(2, plan):
        raise RuntimeError("plan mismatch")
    notify = one(1, rb"3#3: notify eventfd: (\d+)")
    # Trace only tasks executed on B before the A event loop stops.
    work = {}
    active = None
    barrier = None
    method = b"12" if sendfile else b"9"
    prefix = rb"GLENDA:NGINX F" + method + rb" pid=3 tid=4 fd=(\d+) object=(\d+) inode=(\d+) offset=(\d+) bytes=(\d+).*?errno=0"
    for i, line in enumerate(lines[2], 1):
        if b"GLENDA:WEB pending tcp=" in line:
            break
        if m := re.search(rb'3#4: run task #(\d+) in thread pool "files"', line):
            task = int(m[1])
            if task in work or active is not None:
                raise RuntimeError("duplicate B task")
            work[task] = active = dict(task=task, run_B=i)
        if active is None:
            continue
        if b"GLENDA:WEB overlap begin " in line:
            if barrier:
                raise RuntimeError("duplicate observation barrier")
            barrier = dict(task=active["task"], begin_B=i, progress=[])
        if b"GLENDA:WEB overlap query " in line:
            q = re.search(rb"peer=1 pid=3 tid=3 boot=(\d+) rpc=(\d+) epoch=(\d+) serial=(\d+)", line)
            if not barrier or not q or q[1] != image[1]:
                raise RuntimeError("unmatched A carrier")
            barrier["progress"].append(dict(line_B=i, rpc=int(q[2]), epoch=int(q[3]), serial=int(q[4])))
        if b"GLENDA:WEB overlap end " in line:
            if not barrier or "end_B" in barrier or active["task"] != barrier["task"]:
                raise RuntimeError("unmatched B carrier")
            barrier["end_B"] = i
        if m := re.search(prefix, line):
            if "provider_B" in active:
                raise RuntimeError("repeated provider operation")
            active.update(provider_B=i, fd=int(m[1]), object=int(m[2]), inode=int(m[3]),
                          offset=int(m[4]), length=int(m[5]))
        if m := re.search(rb'3#4: complete task #(\d+) in thread pool "files"', line):
            if int(m[1]) != active["task"]:
                raise RuntimeError("task mismatch")
            active["done_B"] = i
            active = None

    dispatch = handler = None
    for i, line in enumerate(lines[1], 1):
        if b"GLENDA:WEB stopped pid=3 tid=3" in line and b"drain=true" in line:
            break
        if b"3#3: epoll: fd:" + notify + b" ev:0001" in line:
            dispatch = i
        if b"3#3: thread pool handler" in line:
            handler = i
        if m := re.search(rb'3#3: task #(\d+) added to thread pool "files"', line):
            if row := work.get(int(m[1])):
                row["queued_A"] = i
        if m := re.search(rb"3#3: run completion handler for task #(\d+)", line):
            if row := work.get(int(m[1])):
                row.update(dispatch_A=dispatch, handler_A=handler, completion_A=i)
    # A notification can serve a batch. One clean round trip is sufficient
    # for this causal witness. Byte totals are checked over all requests.
    witness = [row for row in work.values()
               if row.get("length") and row.get("done_B") and row.get("completion_A")
               and row.get("queued_A") and row.get("dispatch_A") and row.get("handler_A")
               and row["queued_A"] < row["dispatch_A"] < row["handler_A"] < row["completion_A"]
               and row["run_B"] < row["provider_B"] < row["done_B"]]
    if not witness:
        raise RuntimeError("missing A-post B-file A-epoll causal witness")
    if b"GLENDA:WEB overlap " in b:
        if not barrier or len(barrier["progress"]) != 2 or "end_B" not in barrier:
            raise RuntimeError("incomplete observation barrier")
        x, y = barrier["progress"]
        match = work[barrier["task"]]
        if not (x["rpc"] < y["rpc"] and
                match["run_B"] < barrier["begin_B"] < x["line_B"] < y["line_B"]
                < barrier["end_B"] < match["provider_B"] < match["done_B"]
                and match.get("completion_A") and match.get("queued_A")
                and match["queued_A"] < match["completion_A"]):
            raise RuntimeError("unproved event-loop progress during B request")
    control = {}
    for stage in [4, 5] if evacuating else [4]:
        pattern = rb"GLENDA:WEB control node=[12] stage=" + str(stage).encode() + rb" digest=([a-f0-9]{64})"
        digest = one(1, pattern)
        if digest != one(2, pattern):
            raise RuntimeError("control-plane digest mismatch")
        control[stage] = digest.decode()
    receipts = []
    if evacuating:
        held = re.findall(rb"GLENDA:WEB held tid=(\d+) serial=(\d+) method=70 generation=1", b)
        routed = re.findall(rb"GLENDA:WEB routed tid=(\d+) serial=(\d+) method=71 generation=2", b)
        if not held or sorted(held) != sorted(routed) or len(set(held)) != len(held):
            raise RuntimeError("missing or repeated waiter continuation")
        for tid, serial in held:
            epoch = one(2, rb"GLENDA:NGINX registered peer=1 tid=" + tid +
                        rb" epoch=(\d+) serial=" + serial + rb" target=(?:46|47) ")
            receipts.append(dict(tid=int(tid), epoch=int(epoch), serial=int(serial)))
        for node, data in ((1, a), (2, b)):
            if re.findall(rb"GLENDA:WEB moved node=[12] tid=(\d+) run=2", data) != [b"5", b"3", b"2"]:
                raise RuntimeError(f"missing retire/activation on node {node}")
    return dict(app=image[0].decode(), boots=[int(image[1]), int(image[2])],
                build=image[3].decode(), plan=image[4].decode(), eventfd=int(notify),
                event_loop=dict(node=1, pid=3, tid=3, run=1),
                io=dict(node=2, pid=3, tid=4, run=2, method=int(method)),
                matches=witness, transferred_waits=receipts, control=control, barrier=barrier)
