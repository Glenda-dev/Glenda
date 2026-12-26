#!/usr/bin/env python3
"""Verify Native N4 supervisor, master, control-channel and wait records."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import re

from system import PLATFORMS, digest
from qemu_platform import check


def lifecycle(raw, action):
    signal = 3 if action == "quit" else 15
    lines = raw.decode(errors="replace").splitlines()
    facts = [
        "GLENDA:FORK parent=1 child=2 ", "GLENDA:FORK parent=2 child=3 ",
        "GLENDA:THREAD started tid=4", "GLENDA:THREAD started tid=5",
        "GLENDA:SIGNAL pid=2 tid=2 sig=10 sender=1", "2#2: reopening logs", "3#3: reopening logs",
        "GLENDA:PROCESS exit pid=3 status=137 wait=9", "GLENDA:SIGNAL pid=2 tid=2 sig=17 sender=3",
        "worker process 3 exited on signal 9", "GLENDA:FORK parent=2 child=6 ",
        "GLENDA:THREAD started tid=7", "GLENDA:THREAD started tid=8",
        f"GLENDA:SIGNAL pid=2 tid=2 sig={signal} sender=1",
        "6#6: gracefully shutting down" if action == "quit" else "6#6: exiting",
        "GLENDA:PROCESS exit pid=6 status=0 wait=0", "GLENDA:SIGNAL pid=2 tid=2 sig=17 sender=6",
        "worker process 6 exited with code 0", "GLENDA:PROCESS exit pid=2 status=0 wait=0",
        "Glenda supervisor collected=2 status=0", "GLENDA:PROCESS exit pid=1 status=0 wait=0",
        "GLENDA:NATIVE EXIT status=0 ",
    ]
    sequence = []
    for fact in facts:
        hits = [i for i, line in enumerate(lines, 1) if re.search(re.escape(fact) + r"(?!\d)" if fact[-1].isdigit() else re.escape(fact), line)]
        check(len(hits) == 1, f"{fact}: {hits}")
        sequence.append(hits[0])
    check(sequence == sorted(sequence) and len(set(sequence)) == len(sequence), sequence)
    check(raw.count(b"GLENDA:FORK ") == 3 and raw.count(b"GLENDA:THREAD started ") == 4
          and raw.count(b"GLENDA:PROCESS exit ") == 4
          and not re.search(rb"GLENDA:SIGNAL pid=(3|6) ", raw), "extra process, exit or signal bypass")
    return sequence


def collect(folder):
    path = folder / "report.json"
    result = json.loads(path.read_bytes())
    check(not result["errors"] and set(result["boots"]) == set(PLATFORMS), "incomplete boots")
    body = (Path(__file__).parent / "nginx/index.html").read_bytes()
    boots = {}
    for arch, actions in result["boots"].items():
        for action in ("quit", "term"):
            trial = actions[action]
            log = folder / f"{arch}-{action}.log"
            check(digest(log) == trial["log_sha256"] and trial["wait"] == 9, log)
            for key, status, response in (("before_kill", 200, body), ("after_respawn", 206, body[11:85])):
                record = trial[key]
                check(record["status"] == status and record["bytes"] == len(response) and
                      record["sha256"] == sha256(response).hexdigest(), key)
            boots[log.name] = dict(sha256=digest(log), lines=lifecycle(log.read_bytes(), action))
    return dict(report=digest(path), esp=result["esp_sha256"], logs=boots)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    print(json.dumps(collect(parser.parse_args().folder), sort_keys=True, indent=2))
