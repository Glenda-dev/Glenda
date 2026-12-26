#!/usr/bin/env python3
"""Recompute the single-guest comparison matrix from unmodified images and samples."""
import argparse
from itertools import product
import json
from pathlib import Path
import re

from http_check import PLATFORMS, digest, check, INDEX, BLOCKS
from bench import percentiles


def audit(sample, clients, size, body_hash):
    rows = sample.pop("samples")
    n = clients * 10
    start, end = sample["start_ns"], sample["end_ns"]
    duration = (end - start) / 1e9
    check(duration > 0 and len(rows) == n == sample["requests"] and
          sample["connections"] == clients and sample["bytes"] == n * size and
          sample["duration_s"] == duration and sample["warmup_requests"] == 5 and
          sample["requests_per_second"] == n / duration and
          sample["bytes_per_second"] == n * size / duration, "batch accounting")
    gaps = []
    endpoints = set()
    for client in range(clients):
        group = [r for r in rows if r["client"] == client]
        check([r["seq"] for r in group] == list(range(10)), "connection length")
        first = group[0]
        endpoints.add(first["endpoint"])
        prev = first["start_ns"]
        check(start <= prev <= first["connected_ns"] <= first["checked_ns"], "connection time")
        for r in group:
            elapsed = r["checked_ns"] - prev
            check(r["endpoint"] == first["endpoint"] and r["connected_ns"] == first["connected_ns"]
                  and r["start_ns"] == prev and 0 < r["latency_us"] <= elapsed // 1000
                  and r["checked_ns"] <= end and r["status"] == 200 and r["range"] is None
                  and r["bytes"] == size and r["path"] == sample["path"]
                  and r["sha256"] == body_hash, "response or keep-alive sequence")
            prev = r["checked_ns"]
            if r["seq"]:
                gaps.append(elapsed)
    times = sorted(r["latency_us"] for r in rows)
    check(len(endpoints) == clients and max(gaps) == sample["max_same_socket_completion_gap_ns"]
          and sample["sample_us"] == times and sample["latency_us"] == percentiles(times)
          and sample["through_check_us"] == percentiles(
              (r["checked_ns"] - r["start_ns"]) // 1000 for r in rows), "batch statistics")


def collect(root):
    trials, machines, kernels, revisions = {}, {}, set(), set()
    for mode in ("off", "on"):
        build = (root / f"build-{mode}.log").read_text()
        kernel, = re.findall(r"4 ISA\(s\), kernel FatELF SHA-256 ([a-f0-9]{64})", build)
        kernels.add(kernel)
        image = digest(root / f"media-{mode}/glenda.img")
        stage = root / f"sendfile-{mode}"
        prefix = stage / "usr/local/nginx"
        config = prefix / "conf/nginx.conf"
        actual, = re.findall(rb"^\s*sendfile\s+(on|off);", config.read_bytes(), re.M)
        check(actual.decode() == mode, "sendfile")
        for asset, clients in product(("index", "blocks"), (1, 4)):
            name = f"{mode}-{asset}-{clients}"
            folder = root / "direct" / name
            path = folder / "report.json"
            report = json.loads(path.read_bytes())
            check(report["mode"] == "bench" and not report["errors"] and report["simulation"]
                  and report["guest_cpus"] == 1 and report["sendfile_requested"] == (mode == "on")
                  and report["esp_sha256"] == image and report["nginx"] == "1.30.9"
                  and report["pool"] == 2 and set(report["boots"]) == set(PLATFORMS), name)
            revisions.add(report["revision"])
            filename, body = ("index.html", INDEX) if asset == "index" else ("blocks.bin", BLOCKS)
            file = prefix / "html" / filename
            check(file.read_bytes() == body, "staged response")
            for arch, row in report["boots"].items():
                machine = {k: row.pop(k) for k in ("machine", "qemu", "binary_sha256", "interpreter_sha256")}
                check(machine == machines.setdefault(arch, machine) and machine["qemu"]
                      and machine["machine"]["smp"] == "1" and machine["binary_sha256"] == digest(stage / arch / "init")
                      and machine["interpreter_sha256"] == digest(stage / arch / "lib/ld-glenda.so.1")
                      and row["path"] == "/" + filename and row["config_sha256"] == digest(config)
                      and row["log_sha256"] == digest(folder / f"{arch}-bench.log")
                      and row[asset + "_sha256"] == digest(file)
                      and row[asset + "_bytes"] == len(body), arch)
                audit(row, clients, len(body), digest(file))
            trials[name] = dict(esp_sha256=image, report_sha256=digest(path), boots=report["boots"])
    revision, = revisions
    kernel, = kernels
    check(re.fullmatch("[0-9a-f]{40}", revision), "revision")
    return dict(revision=revision, kernel_sha256=kernel, machines=machines, trials=trials)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    print(json.dumps(collect(parser.parse_args().root), indent=2, sort_keys=True))
