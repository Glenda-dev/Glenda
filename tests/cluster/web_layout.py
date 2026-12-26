"""Replay the two mapping journals without comparing the guests' clocks."""
import argparse
import json
from pathlib import Path
import re

_STAGE = re.compile(rb"GLENDA:WEB layout node=(\d+) seq=(\d+) stage=0x([0-9a-f]+)")
_RESULT = re.compile(
    rb"GLENDA:WEB (un)?map-published tid=(\d+) ticket=(\d+) va=0x([0-9a-f]+) bytes=(\d+) seq=(\d+)"
)


def verify(a, b, required=False):
    """Check local sequencing, the published byte ranges and both prepare/drain receipts."""
    journals = []
    tickets = set()
    live = {}
    end = 0x6000000
    total = peak = count = removed = 0
    for node, log in enumerate((a, b), 1):
        journal = []
        stage, seq = [], 2
        for line in log.splitlines():
            if b"GLENDA:WEB layout " in line:
                m = _STAGE.fullmatch(line)
                if not m or int(m[1]) != node or int(m[2]) != seq:
                    raise ValueError(f"malformed or out of order layout receipt on {node} at {seq}")
                step = int(m[3], 16)
                if step == 0x25B and not stage or step == 0x25D and stage == [0x25B]:
                    stage.append(step)
                elif step == 0x25C and stage in ([0x25B], [0x25B, 0x25D]):
                    journal.append((seq, len(stage) == 2))
                    stage = []
                    seq += 1
                else:
                    raise ValueError(f"unexpected layout stage on {node} at {seq}")
            if b"map-published " not in line:
                continue
            m = _RESULT.fullmatch(line)
            if not m or node != 1 or int(m[2]) != 3:
                raise ValueError("invalid layout publisher")
            unmap, ticket = bool(m[1]), int(m[3])
            va, size, delivered = int(m[4], 16), int(m[5]), int(m[6])
            if (not ticket or ticket in tickets or delivered != count+2 or stage
                    or len(journal) != count+1 or journal[-1] != (delivered, unmap)):
                raise ValueError("missing, repeated or unsealed layout completion")
            if (size | va) & 4095 or size <= 0 or va + size > 256 << 20:
                raise ValueError("invalid layout extent")
            if unmap:
                if live.pop(va, None) != size:
                    raise ValueError("unmap of unknown or partial extension")
                removed += 1
                total -= size
            else:
                if va < end:
                    raise ValueError("reused or overlapping extension")
                end = va + size
                live[va] = size
                total += size
                peak = max(peak, total)
            tickets.add(ticket)
            count += 1
        if stage:
            raise ValueError(f"incomplete layout at node {node}")
        journals.append(journal)
    if journals[0] != journals[1] or len(journals[0]) != count:
        raise ValueError("mismatched layout or missing caller delivery")
    if required and not removed:
        raise ValueError("no complete map and unmap pair")
    return dict(allocations=count-removed, removals=removed, last_sequence=count+1,
                peak_bytes=peak, live_bytes=total, live_extents=len(live))


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("directories", type=Path, nargs="+")
    cli.add_argument("--phase", default="fresh", choices=("fresh", "recovery"))
    args = cli.parse_args()
    for directory in args.directories:
        logs = [(directory / f"{args.phase}-{node}.log").read_bytes() for node in (1, 2)]
        print(json.dumps(dict(directory=str(directory), **verify(*logs, required=True))))
