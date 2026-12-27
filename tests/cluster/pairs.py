"""Check both queue owners, the same stable operation and the exact two lost receipts."""

import re

from evidence import require


def check_direct(final):
    # All business QPs already sent and received one of each vector. The
    # two committed lists add a WRITE issued by A and a READ issued by C.
    # The aborted operation is an empty Block.
    nodes = {"1", "2", "3"}
    require(len(final) == 3 and set(map(str, final)) == nodes, "missing Word adapter")
    for owner, row in final.items():
        node = str(owner)
        require(set(row["lanes"]) == {f"{peer}.{q}" for peer in nodes - {node} for q in (0, 1)},
                "missing Word completion queue")
        for lane, counters in row["lanes"].items():
            baseline = int(lane.endswith(".1"))
            write = baseline + int((node, lane) == ("1", "2.1"))
            read = baseline + int((node, lane) == ("3", "1.1"))
            require((counters["write"], counters["read"]) == (write, read),
                    f"unexpected reservation transfers on {node}/{lane}")


def verify(logs, online, profile):
    require(profile in (0, 1) and set(online) == set(logs) == {1, 2, 3}, "invalid Word deployment")
    source = online[1]["boot"]
    received = {n: re.findall(rb"GLENDA:PAIR [^\r\n]*", raw) for n, raw in logs.items()}
    expected = {n: [] for n in logs}
    cases = []
    for i, peer in enumerate((2, 3, 3), 1):
        serial = 0x5700000000000000 + (i << 32) + 1
        op = f"{source}:{serial}"
        mode = 1 if not profile else 3 if i == 2 else 2
        order = "X" if i == 1 else "Y"
        phase, progress, xwake, ywake = (6, 0, 5, 0) if i == 3 else (8, 4, 1, 1)
        for method, state in ((72, 2), (73, phase)):
            expected[peer].append(
                f"GLENDA:PAIR unknown id={peer} case={i} op={op} method={method} phase={state}".encode())
        expected[peer].append(
            (f"GLENDA:PAIR receiver id={peer} case={i} op={op} mode={mode} bytes={48 * progress} "
             f"phase={phase} progress={progress} y-wake={ywake} queries=2 replay=72,73 unrelated=1").encode())
        expected[1].append(
            (f"GLENDA:PAIR source case={i} peer={peer} boot={online[peer]['boot']} op={op} first={order} "
             f"mode={mode} cmp=6 phase={phase} progress={progress} x-wake={xwake} "
             "route=70,71 claims=6 drains=6 stale=denied unrelated=1").encode())
        cases.append(dict(target=peer, op=[source, serial], first=order, phase=phase, mode=mode,
                          bytes=48 * progress, affected=progress, wake_after=[xwake, ywake]))
    for node, lines in expected.items():
        require(received[node] == lines, f"unexpected Word transcript on node {node}")
        complete = f"GLENDA:NODE completed id={node} workload=pairs".encode()
        require(logs[node].count(complete) == 1 and logs[node].find(complete) > logs[node].find(lines[-1]),
                f"missing or premature completion on node {node}")
    result = dict(cases=cases, claims=18, unknown=6, queries=6)
    # Old recordings predate these checkpoints. Never accept a partial
    # competition transcript as a complete new-format run.
    if any(b"GLENDA:C4 " in data for data in logs.values()):
        result["competition"] = verify_competition(logs, source)
    return result


def verify_competition(logs, source):
    expected = {n: [] for n in (1, 2, 3)}
    cases = []
    for case, target in ((1, 2), (2, 3)):
        base = 0x5700000000000000 + (case << 32)
        owner = f"{source}:{base+1}"
        held = (f"GLENDA:C4 held case={case} op={owner} start=10 deadline=15 "
                "cancel=14 expire=15 x=6 y=6 events=0").encode()
        expected[1].append(held)
        outcomes = []
        for waiter, first, winner, outcome, result, errno in (
                (2, "cancel", 4, -13, 0, 0), (3, "timeout", 5, 0, -1, 110), (4, "wake", 3, 0, 0, 0)):
            serial = base + 100 + waiter
            ident = f"case={case} waiter={waiter} op={source}:{serial}"
            expected[target].append(
                f"GLENDA:C4 receiver {ident} first={first} winner={winner} deadline=5".encode())
            expected[1].append(
                (f"GLENDA:C4 source {ident} route=70,71 generation=2 old=denied "
                 f"outcome={outcome} result={result} errno={errno} dispatch=1").encode())
            outcomes.append(dict(waiter=waiter, op=[source, serial], first=first, outcome=outcome,
                                 result=result, errno=errno))
        ack = f"GLENDA:PAIR unknown id={target} case={case} op={owner} method=73 phase=8".encode()
        done = f"GLENDA:PAIR receiver id={target} case={case} op={owner} ".encode()
        closed = f"GLENDA:PAIR source case={case} ".encode()
        require(logs[target].index(ack) < logs[target].index(expected[target][0])
                < logs[target].index(expected[target][-1]) < logs[target].index(done),
                "winner outside 73 recovery")
        require(logs[1].index(held) < logs[1].index(expected[1][-1]) < logs[1].index(closed),
                "dispatch outside migration fence")
        cases.append(dict(target=target, requeue=[source, base+1], held=3,
                          dispatches=3, old_route="denied", winners=outcomes))
    for node, rows in expected.items():
        require(re.findall(rb"GLENDA:C4 [^\r\n]*", logs[node]) == rows,
                f"wrong same-waiter race on node {node}")
    return cases
