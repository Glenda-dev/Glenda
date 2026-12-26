"""Reduce private cluster evidence to a path-free, credential-free report."""

import argparse
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path
import re
import sys

from evidence import audit


def reboot(report, log):
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    from persona.recovery import verify_reboot

    return verify_reboot(report, log)


def summarize(report, cache):
    raw = (report / "membership.json").read_bytes()
    log = json.loads(raw)
    phase = "recovered" if "loss" in log else "fresh"
    result = audit(report, phase, cache)
    consoles = [(report / f"{phase}-{i}.log").read_bytes() for i in range(1, 4)]
    nodes = log["boots"][-1]
    profile = nodes["1"]["profile"]
    if profile not in (0, 1) or {k: n["profile"] for k, n in nodes.items()} != {
        "1": profile,
        "2": profile,
        "3": profile,
    }:
        raise ValueError("inconsistent profile")
    method = log["workload"]
    for i, text in enumerate(consoles, 1):
        if f"GLENDA:NODE completed id={i} workload={method}".encode() not in text:
            raise ValueError("missing node completion")

        vectors = f"GLENDA:VECTORS verified node={i} profile={profile} count={4 + profile * 8}"
        if vectors.encode() not in text:
            raise ValueError("missing transport vectors")
    phases = log["rxe"][phase]["phases"]
    counters = {}
    for sender, peer in (("1", "2"), ("2", "1")):

        def measure(phase):
            return phases[phase][sender]["lanes"][peer + ".1"]

        final = measure("final")
        if profile == 0:
            if any(final.values()):
                raise ValueError("unexpected RC activity")
            continue
        active = measure("active")
        if any(active[name] < 1 for name in ("send", "recv", "write", "read")):
            raise ValueError("missing RC vectors")
        delta = {name: final[name] - active[name] for name in ("send", "recv")}
        if min(delta.values()) < 1:
            raise ValueError("no measured RC payload progress after vectors")
        counters[sender] = delta

    data = {
        "arch": log["arch"],
        "workload": method,
        "profile": profile,
        "membership_sha256": sha256(raw).hexdigest(),
        "console_sha256": [sha256(text).hexdigest() for text in consoles],
        "tid": result["tid"],
        "remote_syscalls": len(result["syscalls"]),
        "syscall_counts": dict(sorted(Counter(result["syscalls"]).items())),
        "rc_business_delta": counters,
    }
    if "loss" in log:
        data["reboot"] = reboot(report, log)
    if method == "persona":
        data["evidence"] = result["evidence"]
        data["shared_bytes"] = result["shared_bytes"]
    elif method == "linux-nginx":
        if "loss" in log:
            for key in ("ranges", "accepted", "reused"):
                data[key] = result[key]
        for k in (
            "configured_sendfile",
            "pread",
            "sendfile",
            "bytes",
            "file_fd",
            "eventfd_writes",
            "nginx_sha256",
        ):
            data[k] = result[k]
        data["overlapping_dispatches"] = len(
            set(re.findall(rb"local tid=3 while pending tid=\d+ seq=(\d+)", consoles[0]))
        )
        data["validated_pages"] = [
            int(v) for v in re.findall(rb"cohort validated pages=(\d+)", consoles[1])
        ]
    return data


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path, nargs="+")
    parser.add_argument("--cache", type=Path, required=True)
    opts = parser.parse_args()
    print(json.dumps([summarize(p, opts.cache) for p in opts.report], indent=2))
