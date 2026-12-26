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
