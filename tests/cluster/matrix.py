#!/usr/bin/env python3
"""Launch or independently verify the four-ISA Native Nginx matrix."""

import argparse
from itertools import product
import json
import os
from pathlib import Path
import re
import subprocess
import sys

import bench
import evidence
from evidence import digest, require, valid_id
import web_report
import web_trace

HERE = Path(__file__).resolve().parent
BLOCKS = bytes(i % 251 for i in range(262181))
INDEX = (HERE.parent / "native/nginx/index.html").read_bytes()
CASES = set(product(evidence.ISAS, (0, 1), (False, True), (4, 12)))


def distributed(web):
    """Check the A/B keepalive, ranges, negative lookup and new connection."""
    rows = web["requests"]
    sequence = [("/index.html", INDEX, None), ("/", INDEX, None),
                ("/index.html", INDEX, [11, 85]), ("/missing", None, None),
                ("/blocks.bin", BLOCKS, None), ("/blocks.bin", BLOCKS, [65523, 131081]),
                ("/index.html", INDEX, None), ("/index.html", INDEX, None)]
    require(web["new"] != web["old"] and len(rows) == len(sequence), "HTTP socket sequence")
    total = 0
    for record, (path, content, span) in zip(rows, sequence):
        require(record["path"] == path and record["range"] == span, "wrong request or range")
        if content is None:
            require(record["status"] == 404, "missing negative request")
            continue
        body = content if span is None else content[slice(*span)]
        require(record["status"] == (206 if span else 200)
                and record["bytes"] == len(body) and record["sha256"] == digest(body),
                "wrong HTTP status or response")
        total += len(body)
    require(rows[0]["etag"] and rows[0]["etag"] == rows[-1]["etag"] and total == web["prefix"],
            "changed HTTP object or provider length")


def check_single(path, cluster):
    raw = path.read_bytes()
    base = json.loads(raw)
    arch = cluster["arch"]
    require(base["mode"] == "bench" and base["simulation"] is True, "invalid single-node report")
    if base["sendfile_requested"] != cluster["sendfile"]:
        return None
    require(arch not in base["errors"], "failed single-node trial")
    row = base["boots"][arch]
    load = cluster["batches"]["keepalive"]
    if row["path"] != "/index.html" or row["connections"] != load["connections"]:
        return None
    serial = (path.parent / f"{arch}-bench.log").read_bytes()
    require(digest(serial) == row["log_sha256"] and b"Glenda UEFI: verified boot payloads" in serial
            and serial.count(b"GLENDA:FORK ") == 1 and b"GLENDA:PROCESS exit" not in serial
            and serial.count(b"getrlimit(RLIMIT_NOFILE): 128:128") == 1,
            "missing or inconsistent single-node guest log")
    require(all(base[key] == cluster[key] for key in ("revision", "nginx", "pool"))
            and all(row[key] == cluster[key] for key in ("machine", "qemu", "binary_sha256",
                    "config_sha256", "index_sha256", "index_bytes", "cache"))
            and all(row[key] == load[key] for key in ("requests", "connections", "bytes"))
            and row["warmup_requests"] == 5 and row["blocks_sha256"] == digest(BLOCKS)
            and base["guest_cpus"] == int(cluster["machine"]["smp"]), "different single-node inputs")
    samples = row["samples"]
    require(len(samples) == row["requests"] and all(
                r["status"] == 200 and r["sha256"] == digest(INDEX) and r["bytes"] == len(INDEX)
                and row["start_ns"] <= r["start_ns"] <= r["checked_ns"] <= row["end_ns"]
                for r in samples), "wrong single-node response")
    duration = (row["end_ns"] - row["start_ns"]) / 1e9
    require(duration > 0 and row["duration_s"] == duration
            and row["requests_per_second"] == len(samples)/duration
            and row["latency_us"] == bench.percentiles(s["latency_us"] for s in samples),
            "wrong single-node statistics")
    return dict(report=digest(raw), esp=base["esp_sha256"], log=row["log_sha256"], nofile=128,
                rate=row["requests_per_second"], latency_us=row["latency_us"])


def compact_batch(row):
    return {k: row[k] for k in ("connections", "requests", "bytes", "requests_per_second",
                "latency_us", "max_same_socket_completion_gap_ns", "provider_bytes_by_tid",
                "again", "copy", "wait_registrations")}


def verify(folder, singles=()):
    report = bench.summarize(folder, [])
    require(report["status"] == "simulation_pass" and report["simulation"] is True
            and report["phase"] == "fresh" and report["dev_slice"] is False
            and report["debug"] is False, f"{folder.name} needs a fresh release four-slice run")
    require(valid_id(report["revision"], 40) and valid_id(report["binary_sha256"])
            and valid_id(report["config_sha256"]), "missing revision, binary or config")
    offline = report["web"] == 12
    require(report["web"] in (4, 12) and report["deployment"] == ("A-offline" if offline else "A/B")
            and report["nginx"] == "1.30.9" and report["pool"] == 2
            and type(report["sendfile"]) is bool and report["index_bytes"] == len(INDEX)
            and report["index_sha256"] == digest(INDEX), "wrong Nginx workload")
    area = evidence.replay(folder, evacuated=offline)
    meta = json.loads((folder / "membership.json").read_bytes())
    web = meta["nginx"]
    require(meta["workload"] == "nginx" and len(meta["boots"]) == 1
            and all(area[k] == report[k] for k in ("arch", "profile", "qemu"))
            and web["blocks_sha256"] == digest(BLOCKS), "mismatched workload or transport")
    logs = []
    for node in evidence.NODES:
        name = f"fresh-{node}.log"
        raw = (folder / name).read_bytes()
        full = (folder / "bench-load" / name).read_bytes()
        require(full.startswith(raw) and b"GLENDA:NODE failure" not in full
                and b"GLENDA:FAIL" not in full, "broken guest log continuity")
        area["receipts"]["bench-load/" + name] = digest(full)
        if node != "3":
            require(f"GLENDA:WEB opt-in node={node} policy={report['web']} ".encode() in raw
                    and b"GLENDA:PROCESS exit" not in full
                    and full.count(b"GLENDA:FORK ") == int(node == "1"), "worker lifetime or policy")
        logs.append(raw)
    a, b, _ = logs
    require(a.count(b"getrlimit(RLIMIT_NOFILE): 192:192") == 1, "unverified file limit")
    require(bench.registrations(b) == report["acceptance_waits"], "registration count changed")
    proof = web_trace.check(a, b, report["sendfile"], offline)
    require(json.loads(json.dumps(proof)) == web["execution"]
            and proof["app"] == area["fabric"]["app"] and proof["boots"] == area["boots"][:2],
            "wrong application backing, boot or execution trace")
    metrics = report["source_metrics"]
    require(set(metrics["by_tid_ns"] or {}) == ({"2", "3", "4", "5"} if offline else {"4"}),
            "missing source retirement costs")
    cache = None
    if offline:
        cache_rows = re.findall(rb"GLENDA:WEB cache generation=40 hits=(\d+) misses=(\d+) "
                                rb"fetched=(\d+) calls=(\d+) evictions=(\d+)", b)
        require(len(cache_rows) == 1 and all(int(n) > 0 for n in cache_rows[0][:4]),
                "missing generation 40 cache statistics")
        cache = dict(zip(("hits", "misses", "fetched", "calls", "evictions"), map(int, cache_rows[0])))
        for name in ("fresh-evacuation.jsonl", "e2fsck.log"):
            area["receipts"][name] = digest((folder / name).read_bytes())
        require(b"GLENDA:HANDOFF B old-result mount=8 volume=42" in b
                and b"GLENDA:HANDOFF A COMMIT old-flush=denied" in a
                and b"reports=2 passes=2 local-services=3" in a, "missing transfer decision or census")
    else:
        distributed(web)
        web_report.verify_barrier(proof, b, False)
    trials = [trial for path in singles if (trial := check_single(path, report))]
    require(len(trials) == int(bool(singles)), "expected one matching single-node baseline")
    fields = ("arch", "revision", "profile", "sendfile", "web", "machine", "qemu",
              "deployment", "binary_sha256", "config_sha256", "report_sha256", "source_metrics",
              "transition", "acceptance_waits", "concurrency", "requests_per_client")
    result = {key: report[key] for key in fields}
    result.update(kernel=area["kernel"], nofile=192,
                  inputs=digest(json.dumps(area["receipts"], sort_keys=True).encode()),
                  fabric=area["fabric"], baseline=trials[0] if trials else None, cache=cache,
                  io=proof["io"], task_witnesses=len(proof["matches"]), overlap=bool(proof["barrier"]),
                  waiters=len(proof["transferred_waits"]), prefix=web["prefix"],
                  batches={k: compact_batch(report["batches"][k]) for k in ("small_fresh", "keepalive")})
    return result


def combine(rows, complete):
    keys = {(r["arch"], r["profile"], r["sendfile"], r["web"]) for r in rows}
    require(keys and keys <= CASES and len(rows) == len(keys), "missing, unknown or repeated cell")
    require(not complete or keys == CASES, f"incomplete matrix, missing {sorted(CASES - keys)}")
    require(not complete or all(r["baseline"] for r in rows), "missing single-node baseline")
    require(len({r["fabric"]["app"] for r in rows}) == len(rows), "reused application backing")
    for field in ("kernel", "revision", "concurrency", "requests_per_client"):
        require(len({r[field] for r in rows}) == 1, f"mixed {field}")
    require(len({(r["fabric"]["linux"], r["fabric"]["initrd"]) for r in rows}) == 1,
            "mixed RXE images")
    for arch, sendfile in product(evidence.ISAS, (False, True)):
        group = [row for row in rows if row["arch"] == arch and row["sendfile"] == sendfile]
        if group:
            for key in ("binary_sha256", "config_sha256", "machine", "qemu", "baseline"):
                require(all(r[key] == group[0][key] for r in group), f"mixed {arch} {key}")
    return dict(revision=rows[0]["revision"], status="simulation_pass" if complete else "subset",
                kernel=rows[0]["kernel"], cases=len(rows),
                has_single=all(r["baseline"] is not None for r in rows), trials=rows)


def launch(opts):
    require(opts.profile == "tls" or opts.allow_isolated_rc,
            "RC requires explicit --allow-isolated-rc inside the isolated fixture")
    require(opts.profile != "tls" or not opts.allow_isolated_rc, "TLS runs cannot request RC")
    profiles = {"tls": [0], "rc": [1], "both": [0, 1]}[opts.profile]
    root = HERE.parents[1]
    revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip()
    subprocess.run(["git", "diff", "--quiet", "HEAD"], cwd=root, check=True)
    require(not opts.out.exists() or not any(opts.out.iterdir()), "choose an empty output directory")
    opts.out.mkdir(parents=True, exist_ok=True)
    for arch, sendfile, profile, mode in product(opts.arch or sorted(evidence.ISAS),
                                                  (False, True), profiles, (12, 4)):
        method = "on" if sendfile else "off"
        case = opts.out / f"{arch}-p{profile}-{method}-web{mode}"
        cmd = [sys.executable, "-B", str(HERE / "run.py"), arch, "--workload", "nginx",
               "--cold-only", "--web", str(mode), "--profile", str(profile),
               "--rxe", str(opts.rxe.resolve()), "--root", str(opts.root.resolve()),
               "--glenda", str(opts.glenda.resolve()), "--report", str(case.resolve()),
               "--web-root", str(opts.web_root.resolve() / f"sendfile-{method}"),
               "--bench", str(opts.bench), "--bench-concurrency", str(opts.concurrency),
               "--timeout", str(opts.timeout)]
        if profile:
            cmd.append("--allow-isolated-rc")
        print("Launching", case.name, flush=True)
        subprocess.run(cmd, cwd=root, check=True, env=dict(os.environ, GLENDA_REVISION=revision))
        row = verify(case)
        require((row["arch"], row["profile"], row["sendfile"], row["web"]) ==
                (arch, profile, sendfile, mode), "runner returned the wrong cell")


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    actions = cli.add_subparsers(dest="action", required=True)
    run = actions.add_parser("launch", help="run independent cold boots in a clean checkout")
    for name in ("glenda", "root", "web-root", "rxe", "out"):
        run.add_argument("--" + name, type=Path, required=True)
    run.add_argument("--arch", action="append", choices=sorted(evidence.ISAS))
    run.add_argument("--profile", choices=("tls", "rc", "both"), default="tls")
    run.add_argument("--allow-isolated-rc", action="store_true")
    run.add_argument("--bench", type=int, default=10)
    run.add_argument("--concurrency", type=int, default=1)
    run.add_argument("--timeout", type=int, default=350)
    check = actions.add_parser("verify", help="verify all 32 cells without running QEMU")
    check.add_argument("trials", nargs="+", type=Path)
    check.add_argument("--single", type=Path, action="append", default=[])
    check.add_argument("--subset", action="store_true", help="diagnostics only, no matrix pass")
    opts = cli.parse_args()
    if opts.action == "launch":
        require(not opts.arch or len(set(opts.arch)) == len(opts.arch), "repeated architecture")
        launch(opts)
    else:
        rows = [verify(p, opts.single) for p in sorted(opts.trials)]
        print(json.dumps(combine(rows, not opts.subset), indent=2))


if __name__ == "__main__":
    main()
