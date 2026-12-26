"""Check the same 16 durable handoff operations across a whole-cluster restart."""

from collections import Counter
import re

from evidence import require

BOUNDARIES = (("prepare", 2), ("seal", 3), ("commit", 1), ("accept", 2),
              ("external", 3), ("grant", 3), ("activate", 2), ("receipt", 1))
# Historical State.phase and generation in each independent journal. C has
# no seal operation before the prepare receipt. Phase zero denotes absence.
STATES = {
    1: [(3, 7)]*2 + [(2, 7)]*3 + [(4, 8)]*10 + [(8, 8)],
    2: [(1, 7)] + [(2, 7)]*6 + [(4, 8)] + [(2, 7)]*2 + [(4, 8)]*3 + [(5, 8)]*3,
    3: [(0, 40)]*2 + [(3, 40)] + [(9, 41)]*8 + [(5, 42)]*5,
}


def verify(logs, source_boot, recovered):
    kind = "replay" if recovered else "held"
    for node in (1, 2, 3):
        expected = []
        for point, (name, actor) in enumerate(BOUNDARIES):
            if not recovered and actor != node:
                continue
            for saved in (0, 1):
                index = point*2 + saved
                serial = (0x56 << 56) + 100 + index
                msg = (f"GLENDA:CUTS {kind} id={node} point={name} persisted={str(bool(saved)).lower()} "
                       f"op={source_boot}:{serial}")
                if recovered:
                    phase, gen = STATES[node][index]
                    msg += f" phase={phase} generation={gen} serving=false"
                expected.append(msg.encode())
        rows = re.findall(rb"GLENDA:CUTS " + kind.encode() + rb" [^\r\n]*", logs[node])
        require(Counter(rows) == Counter(expected), f"wrong {kind} records on node {node}")
        require(b"GLENDA:CUTS reopen " not in logs[node], "reopen and reboot runs must be independent")
    return len(BOUNDARIES) * 2


def verify_budget(logs, source_boot, previous=None):
    """Check the conserved shares and join the two races to C's durable winner."""
    start = (0x56 << 56) + 4096
    gib = 1 << 30
    kind = "held" if previous is None else "replay"
    rows = {n: re.findall(rb"GLENDA:BUDGET [^\r\n]+", logs[n]) for n in (1, 2, 3)}
    expected = {n: [] for n in rows}
    winners = []
    for i in range(2):
        options = {start + 10 + 2*i, start + 11 + 2*i}
        if previous is None:
            require(len(rows[1]) > i, "missing reservation race")
            match = re.fullmatch(rb"GLENDA:BUDGET race case=(\d+) winner=(\d+):(\d+) refused=(\d+) locked=(true|false)",
                                 rows[1][i])
            require(match, "missing original placement operations")
            n, boot, winner, refused = map(int, match.groups()[:4])
            require((n, boot) == (i, source_boot) and {winner, refused} == options
                    and match[5] == (b"true" if i else b"false"), "wrong final RAM unit race")
            expected[1].append(rows[1][i])
        else:
            winner = previous["winners"][i]
            require(winner in options, "unknown prior reservation")
        expected[3].append(
            (f"GLENDA:BUDGET {kind} id=3 plan={i} winner={source_boot}:{winner} phase={4 if i else 2} "
             "free=0 use=0 permit=denied").encode())
        winners.append(winner)
    # A's unresolved debit and B's received share are one transfer. Only
    # the first fixture lacks a B receipt, so only that debit adds to 64.
    for i, (x, y) in enumerate(((2, 0), (2, 5), (8, 5))):
        for node, balances in ((1, (x, 24, 8 if x == 2 else 0)), (2, (y, 40 if y else 32, 0))):
            phase, free, pending = balances
            expected[node].append(
                (f"GLENDA:BUDGET {kind} id={node} share={i} op={source_boot}:{start+i} "
                 f"phase={phase} free={free*gib} pending={pending*gib}").encode())
    for i in range(2):
        expected[1].append(f"GLENDA:BUDGET {kind} id=1 plan={i} reserved=2 free=0 use=0".encode())
    for node in rows:
        require(rows[node] == expected[node], f"unexpected budget records at {kind} on {node}")
    return dict(transfer_ops=[[source_boot, start+i] for i in range(3)], total_bytes=64*gib,
                pending_bytes=[8*gib, 8*gib, 0], credited_bytes=[0, 8*gib, 8*gib],
                winners=winners, permits=0)


def verify_flow(logs, source, target, first_version):
    """Match the original C completion to A's held-credit and revoke sequence."""
    code = 0x58 << 56
    rows = {n: re.findall(rb"GLENDA:FLOW ([^\r\n]+)", logs[n]) for n in (1, 2, 3)}
    require(len(rows[1]) == 3 and not rows[2] and len(rows[3]) == 2, "incomplete pressure run")
    take, revoke, drain = rows[1]
    event = f"{target}:{code + 13}"
    m = re.fullmatch(
        (f"A source={source} target={target} held=2/2 take={code+2} W3={event} "
         r"member=([1-9]\d*) cancel=noted check=stable claim=1 wrong=stale duplicate=ok").encode(), take)
    require(m and int(m[1]) >= first_version, "wrong pending result or stale member view")
    require(revoke == f"A revocation source={source} parent=41 child=42 late=denied held=2/2".encode(),
            "revocation outside the stalled receive")
    slots = re.fullmatch(
        rb"A drained slots=([1-9]\d*),([1-9]\d*) reused=([1-9]\d*) generation=changed copies=8192 "
        rb"old_sid=denied old_token=denied release=stable prefix=blocked changed=denied elapsed_ns=([1-9]\d*)",
        drain)
    require(slots and slots[1] != slots[2] and slots[2] == slots[3], "invalid staging slot reuse")
    require(rows[3] == [
        f"C source={source} held=2/2 op={event} W3=1 claim=1".encode(),
        f"C source={source} held=2/2 cancelled=true acknowledged=true release=2".encode(),
    ], "C failed to confirm the held delivery and cancellation")
    require(logs[1].index(drain) < logs[1].find(b"GLENDA:CUTS window id=1 ") <
            logs[1].find(b"GLENDA:CUTS revoke id=1 "), "missing window inspection before revocation completed")
    return dict(normal_credits=2, held=2, member_version=int(m[1]), take=[source, code+2],
                read=[target, code+13], claim=1, stale_ack="refused", duplicate_ack="stable",
                slots=[int(slots[1]), int(slots[2])], reused=int(slots[3]), elapsed_ns=int(slots[4]),
                sealed_bytes=8192, corrupt_bytes_accepted=0)
