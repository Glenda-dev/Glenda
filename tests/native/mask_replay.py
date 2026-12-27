#!/usr/bin/env python3
"""Check masked mixed-wait evidence against individual contradictions."""
import argparse
import json
from pathlib import Path
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "cluster"))
from libc_move import verify_masks


def check(folder):
    logs = [(folder / f"fresh-{i}.log").read_bytes() for i in (1, 2, 3)]
    meta = json.loads((folder / "membership.json").read_bytes())
    result = verify_masks(*logs, meta)
    moved = str(result["moved"]).encode()
    rejected = []

    def reject(label, node, old, new):
        changed = logs.copy()
        if old not in changed[node-1]:
            raise RuntimeError(f"no observation for {label}")
        changed[node-1] = changed[node-1].replace(old, new, 1)
        try:
            verify_masks(*changed, meta)
        except (ValueError, RuntimeError):
            rejected.append(label)
        else:
            raise RuntimeError(f"accepted {label} in {folder}")

    for node in (1, 2):
        reject(f"no-pending-{node}", node, b"C8 ppoll unblocked pending", b"")
        reject(f"no-interrupt-{node}", node, b"C8 pselect interrupted after register", b"")
        reject(f"no-restoration-{node}", node, b"C8 timeout ready restored", b"")
        reject(f"changed-sender-{node}", node, b"tid=3 sig=12 sender=3", b"tid=3 sig=12 sender=2")
    reject("wrong-mask", 2, b"C8 temporary mask carried", b"")
    reject("wrong-route", 2, b"routed tid=3 serial=" + moved, b"routed tid=3 serial=0")
    reject("wrong-waiter", 2, b"mixed-ready tid=3 serial=" + moved, b"mixed-ready tid=3 serial=0")
    reject("replaced-fd", 2, b"mixed peer=2 tid=3", b"mixed peer=1 tid=3")
    cancelled = str(result["interrupted"][1]).encode()
    reject("double-result", 2, b"C8 temporary mask carried",
           b"C8 temporary mask carried\nGLENDA:WEB mixed-ready tid=3 serial=" + cancelled + b" sender=2 method=2")
    return dict(trial=folder.name, profile=result["profile"], rejected=rejected)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folders", type=Path, nargs="+")
    args = parser.parse_args()
    print(json.dumps([check(d) for d in sorted(args.folders)], indent=2))
