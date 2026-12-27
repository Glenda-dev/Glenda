#!/usr/bin/env python3
"""Recheck all single-machine boot records and build a compact matrix."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import re

from suite import ALL, FAULTS, MACHINES, MEASURE, PROBES
from system import add_expectations, inspect_log


def require(ok, what):
    if not ok:
        raise ValueError(str(what))


HTTP = {"web", "send", "life"}


def http_evidence(case, data, suffix, record, log):
    from http_check import BLOCKS, INDEX, FATAL, inspect

    out = log.read_bytes()
    require(not any(marker in out for marker in FATAL), log)
    require(data["sendfile_requested"] == (case == "send"), log)

    def check_response(row, path, body, span=None):
        status = 404 if body is None else 206 if span else 200
        require((row["path"], row["status"], row["range"]) == (path, status, span), log)
        if body is None:
            require(row["bytes"] > 0 and not row["etag"], log)
        else:
            content = body[slice(*span)] if span else body
            require(row["bytes"] == len(content) and row["sha256"] == sha256(content).hexdigest(), log)

    if case == "life":
        check_response(record["before_kill"], "/index.html", INDEX)
        check_response(record["after_respawn"], "/index.html", INDEX, [11, 85])
        signal = 3 if suffix == "quit" else 15
        markers = (b"GLENDA:FORK parent=2 child=3 ", b"GLENDA:SIGNAL pid=2 tid=2 sig=10 sender=1",
                   b"3#3: reopening logs", b"GLENDA:PROCESS exit pid=3 status=137 wait=9",
                   b"GLENDA:FORK parent=2 child=6 ", b"GLENDA:THREAD started tid=8",
                   f"GLENDA:SIGNAL pid=2 tid=2 sig={signal} sender=1".encode(),
                   b"GLENDA:PROCESS exit pid=6 status=0 wait=0", b"GLENDA:PROCESS exit pid=2 status=0 wait=0",
                   b"Glenda supervisor collected=2 status=0", b"GLENDA:NATIVE EXIT status=0 ")
        require(record["wait"] == 9 and out.count(b"GLENDA:FORK parent=2 ") == 2, log)
        require(all(out.count(marker) == 1 for marker in markers), log)
        require(all(out.index(a) < out.index(b) for a, b in zip(markers, markers[1:])), log)
        return dict(signal=signal, wait=record["wait"], replacement=6, range_sha256=record["after_respawn"]["sha256"])

    rows = record["keepalive"]
    expected = (("/index.html", INDEX), ("/", INDEX), ("/index.html", INDEX, [11, 85]),
                ("/missing", None), ("/index.html", INDEX), ("/blocks.bin", BLOCKS),
                ("/blocks.bin", BLOCKS, [65523, 131081]))
    for row, spec in zip(rows, expected, strict=True):
        check_response(row, *spec)
    check_response(record["new_connection"], "/index.html", INDEX)
    require(rows[0]["etag"] and rows[0]["etag"] == rows[4]["etag"], log)
    require(out.count(b"GLENDA:FORK ") == 1 and out.count(b"GLENDA:THREAD started ") == 2
            and b"GLENDA:PROCESS exit" not in out, log)
    trace = record["trace"]
    actual = inspect(out, 2, case == "send")
    actual["tasks"] = actual["tasks"][:len(trace["tasks"])]
    require(trace == actual and len({t["thread"] for t in trace["tasks"]}) == 2, log)
    return dict(trace=trace, keepalive=[row["status"] for row in rows], blocks=rows[5]["sha256"],
                range_sha256=rows[6]["sha256"], missing_sha256=rows[3]["sha256"])


def audit(folder, entry, kernels, include_boots=False):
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
    http = {}
    expected = None
    if case in FAULTS or case in PROBES:
        parser = argparse.ArgumentParser(add_help=False)
        add_expectations(parser)
        flags = FAULTS[case] if case in FAULTS else ["--expect=" + key for key in PROBES[case]]
        expected = parser.parse_args(flags)
    for arch, result in sorted(data["boots"].items()):
        for suffix in ("quit", "term") if case == "life" else (data.get("mode", ""),):
            log = folder / (arch + ("-" + suffix if suffix else "") + ".log")
            digest = sha256(log.read_bytes()).hexdigest()
            record = result[suffix] if case == "life" else result
            require(digest == record["log_sha256"], log)
            if expected is not None:
                require(inspect_log(arch, log, expected) == record, log)
                if case in PROBES:
                    require(record["interpreter"] == (case != "read"), log)
            if case in HTTP:
                http[log.name] = http_evidence(case, data, suffix, record, log)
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
    boots = http if case in HTTP else data["boots"]
    return {"esp": data["esp_sha256"], "report": entry["sha256"], "logs": logs,
            **({"boots": boots} if include_boots else {}),
            **({"measurement": values} if values else {})}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--http", action="store_true", help="only verify the two HTTP paths and worker lifecycle")
    mode.add_argument("--denials", action="store_true", help="only verify and publish the twelve refusal cases")
    parser.add_argument("folders", nargs="+", type=Path, help="suites ordered by run, retries last")
    args = parser.parse_args()
    selected = set(FAULTS) if args.denials else HTTP if args.http else None
    cases = {}
    kernels = set()
    for folder in args.folders:
        for case, entry in json.loads((folder/"suite.json").read_bytes()).items():
            if selected and case not in selected:
                continue
            if "error" in entry:
                cases.pop(case, None)
            else:
                cases[case] = audit(folder/case, entry, kernels, bool(selected))
    required = selected or set(ALL + list(MEASURE))
    require(set(cases) == required, required ^ cases.keys())
    kernel, = kernels
    print(json.dumps({"kernel": kernel, "cases": cases}, sort_keys=True, separators=(",", ":")))


if __name__ == "__main__":
    main()
