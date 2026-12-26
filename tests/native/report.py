#!/usr/bin/env python3
"""Recheck all single-machine boot records and build a compact matrix."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import re

from suite import ALL, MACHINES, MEASURE


def require(ok, what):
    if not ok:
        raise ValueError(str(what))


def audit(folder, entry, kernels):
    path = folder / entry["report"]
    raw = path.read_bytes()
    require(sha256(raw).hexdigest() == entry["sha256"], path)
    data = json.loads(raw)
    require(not data.get("errors") and set(data["boots"]) == MACHINES, folder)
    kernel, = re.findall(r"4 ISA\(s\), kernel FatELF SHA-256 ([0-9a-f]{64})", (folder/"build.log").read_text())
    kernels.add(kernel)
    case = folder.name
    logs = {}
    values = {}
    for arch, result in sorted(data["boots"].items()):
        for suffix in ("quit", "term") if case == "life" else (data.get("mode", ""),):
            log = folder / (arch + ("-" + suffix if suffix else "") + ".log")
            digest = sha256(log.read_bytes()).hexdigest()
            record = result[suffix] if case == "life" else result
            require(digest == record["log_sha256"], log)
            logs[log.name] = digest
        if case in MEASURE:
            _, mode, asset, concurrency = case.split("-")
            n = int(concurrency)*10
            size = 199 if asset == "index" else 262181
            require(data["sendfile_requested"] == (mode == "on") and
                    result["path"] == ("/index.html" if asset == "index" else "/blocks.bin") and
                    result["requests"] == n and result["connections"] == int(concurrency) and
                    result["bytes"] == size*n and result["warmup_requests"] == 5, path)
            samples = result["sample_us"]
            require(samples == sorted(samples) and len(samples) == n and min(samples) > 0, path)
            for p in (50, 95, 99, 100):
                require(samples[(n*p+99)//100-1] == result["latency_us"][str(p)], path)
            rate = n/result["duration_s"]
            require(rate == result["requests_per_second"], path)
            values[arch] = {"rps": round(rate, 2), "body_Bps": round(rate*size),
                            "latency_us": result["latency_us"], "sample_us": samples}
    return {"esp": data["esp_sha256"], "report": entry["sha256"], "logs": logs,
            **({"measurement": values} if values else {})}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folders", nargs="+", type=Path, help="suites ordered by run, retries last")
    args = parser.parse_args()
    cases = {}
    kernels = set()
    for folder in args.folders:
        for case, entry in json.loads((folder/"suite.json").read_bytes()).items():
            if "error" in entry:
                cases.pop(case, None)
            else:
                cases[case] = audit(folder/case, entry, kernels)
    require(set(cases) == set(ALL + list(MEASURE)), set(ALL + list(MEASURE)) ^ cases.keys())
    kernel, = kernels
    print(json.dumps({"kernel": kernel, "cases": cases}, sort_keys=True, separators=(",", ":")))


if __name__ == "__main__":
    main()
