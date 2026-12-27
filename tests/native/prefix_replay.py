#!/usr/bin/env python3
"""Check that contradictory handover evidence fails without relying on log hashes."""
import argparse
from copy import deepcopy
import json
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[1]/"cluster"))
from libc_move import verify_prefix


def challenge(folder):
    logs = [(folder/f"fresh-{i}.log").read_bytes() for i in (1, 2, 3)]
    metadata = json.loads((folder/"membership.json").read_bytes())
    result = verify_prefix(*logs, metadata)
    tested = []

    def reject(name, evidence, manifest):
        try:
            verify_prefix(*evidence, manifest)
        except (RuntimeError, ValueError):
            tested.append(name)
        else:
            raise RuntimeError(f"accepted {name} in {folder}")

    for label, node, old, new in (
        ("missing-peek", 1, b"S10 peek=3 pending", b""),
        ("peek-moved-cursor", 2, b"peek=true received=3", b"peek=false received=3"),
        ("repeated-prefix", 2, b"want=6 peek=false received=6", b"want=9 peek=false received=9"),
        ("partial-atomic", 2, b"requested=4096 accepted=0", b"requested=4096 accepted=1"),
        ("false-count", 2, b"requested=5000 accepted=3996", b"requested=5000 accepted=5000"),
        ("repeat-write", 2, b"requested=1004 accepted=1004", b"requested=5000 accepted=3996"),
        ("missing-delivery", 2, b"S10 peek delivered abc after waitall", b""),
    ):
        changed = logs.copy()
        if changed[node-1].count(old) != 1:
            raise RuntimeError(label)
        changed[node-1] = changed[node-1].replace(old, new)
        reject(label, changed, metadata)
    line, = re.findall(rb"GLENDA:WEB pipe write [^\n]*requested=5000[^\n]*\n", logs[1])
    reject("duplicate-admission", [logs[0], logs[1].replace(line, line*2), logs[2]], metadata)
    suffix, = re.findall(rb"GLENDA:WEB pipe write [^\n]*requested=1004[^\n]*\n", logs[1])
    release = b"GLENDA:WEB released tcp="
    early = logs[1].replace(suffix, b"").replace(release, suffix + release)
    reject("early-suffix", [logs[0], early, logs[2]], metadata)
    key = b"S10 peek delivered abc after waitall"
    early = logs[1].replace(key, b"").replace(b"S10 waitall=3+6", key + b" S10 waitall=3+6")
    reject("early-peek", [logs[0], early, logs[2]], metadata)
    changed = deepcopy(metadata)
    changed["rxe"]["fresh"]["source_adapter_stopped"] = False
    reject("active-source", logs, changed)
    changed = deepcopy(metadata)
    changed["boots"][0]["2"]["profile"] ^= 1
    reject("profile-changed", logs, changed)
    changed = deepcopy(metadata)
    lane = changed["rxe"]["fresh"]["phases"]["before-stop"]["1"]["lanes"]["2.1"]
    lane["send"] = 1 - result["profile"]
    reject("wrong-transport", logs, changed)
    return dict(trial=folder.name, rejected=tested)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folders", nargs="+", type=Path)
    print(json.dumps([challenge(folder) for folder in parser.parse_args().folders], indent=2))
