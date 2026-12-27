#!/usr/bin/env python3
"""Exercise the private pthread_cond evidence checks with inconsistent logs."""
import argparse
import json
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "cluster"))
from libc_move import verify, verify_conditions


def check(folder):
    a, b, c = [(folder / f"fresh-{i}.log").read_bytes() for i in (1, 2, 3)]
    meta = json.loads((folder / "membership.json").read_bytes())
    tested = []

    def validate(target):
        verify(a, target)
        return verify_conditions(a, target, c, meta)

    result = validate(b)

    def reject(name, log):
        try:
            validate(log)
        except (ValueError, RuntimeError):
            tested.append(name)
        else:
            raise RuntimeError(f"accepted {name} in {folder}")

    for label, old, new in (
        ("lost-cancel", b"C4 cancellation relocked", b""),
        ("lost-timeout", b"C4 timeout relocked", b""),
        ("early-unlock", b"C4 broadcast awaiting mutex", b""),
        ("changed-result", b"requeued 1 timeout 1", b"requeued 0 timeout 1"),
        ("new-route", b"method=71 generation=2", b"method=71 generation=3"),
        ("unheld", b"held tid=5", b"held tid=9"),
        ("reordered", b"C4 follower waiting", b"C4 timer waiting"),
    ):
        reject(label, b.replace(old, new))
    op, = re.findall(rb"GLENDA:NGINX registered peer=2 tid=5 [^\n]+target=46 method=3\b", b)
    reject("late-route", b.replace(b"GLENDA:WEB routed tid=5 ", b"", 1) + b"GLENDA:WEB routed tid=5 ")
    for tid, peer in ((4, 2), (5, 1), (6, 2), (7, 2)):
        epoch, serial = result["waiters"][tid]
        label = f"peer={peer} tid={tid} epoch={epoch} serial={serial} target=46 method=1".encode()
        reject(f"changed-owner-{tid}", b.replace(label, label.replace(b"peer=", b"peer=3")))
    reject("wrong-owner", b.replace(op, op.replace(b"peer=2", b"peer=1")))
    reject("duplicate-requeue", b + b"\n" + op + b"\n")
    reject("lost-requeue", b.replace(op, b""))
    mark = b"C4 broadcast relocked"
    reject("early-relock", mark + b"\n" + b.replace(mark, b""))
    reject("repeated-relock", b + mark + b"\n")
    return dict(trial=folder.name, profile=result["profile"], rejected=tested)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folders", type=Path, nargs="+")
    args = parser.parse_args()
    print(json.dumps([check(d) for d in sorted(args.folders)], indent=2))
