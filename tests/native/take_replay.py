#!/usr/bin/env python3
"""Reject altered bounded Take evidence even with original membership hashes."""
import argparse
import json
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "cluster"))
from libc_move import verify_take


def check(folder):
    a, b, c = [(folder / f"fresh-{i}.log").read_bytes() for i in (1, 2, 3)]
    meta = json.loads((folder / "membership.json").read_bytes())
    result = verify_take(a, b, c, meta)
    rejected = []

    def reject(label, source, target):
        try:
            verify_take(source, target, c, meta)
        except (RuntimeError, ValueError):
            rejected.append(label)
        else:
            raise RuntimeError(f"accepted {label} in {folder}")

    reject("missing-remote", a.replace(b"Port remote timeout and same batch", b""), b)
    reject("missing-local", a, b.replace(b"Port timeout pending wake replay once", b""))
    reject("unverified-grant", a, b.replace(b"take reissue peer=1", b"take reissue peer=2"))
    reject("unverified-wait", a, b.replace(b"take waiting", b""))
    for race in result["races"]:
        peer, ready = race["peer"], race["ready"]
        row = (f"GLENDA:WEB take ready tid=3 serial={ready} take={race['winner']} "
               f"batch={race['batch']}").encode()
        original = f"GLENDA:WEB take timeout tid=3 serial={ready} take={race['expired']}".encode()
        if b.count(row) != 2 or b.count(original) != 1:
            raise RuntimeError("unexpected original evidence")
        reject(f"duplicate-{peer}", a, b.replace(row, row + b"\n" + row, 1))
        reject(f"new-batch-{peer}", a, b.replace(row, row + b"0", 1))
        reject(f"expired-as-winner-{peer}", a, b.replace(original, original.split(b"take=")[0] +
                                                         f"take={race['winner']}".encode()))
        reject(f"missing-timeout-{peer}", a, b.replace(original, b""))
        log = a if peer == 1 else b
        changed = re.sub(rb"h=131075 op=1 errno=10\b", b"h=131075 op=1 errno=8", log)
        reject(f"no-conflict-{peer}", changed if peer == 1 else a, b if peer == 1 else changed)
    return dict(trial=folder.name, profile=result["profile"], rejected=rejected)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folders", type=Path, nargs="+")
    args = parser.parse_args()
    print(json.dumps([check(d) for d in sorted(args.folders)], indent=2))
