"""Measure the existing isolated Native Nginx client, or compare completed reports offline."""

import argparse
from collections import Counter
from concurrent.futures import ThreadPoolExecutor
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import time


def sha(data):
    return hashlib.sha256(data).hexdigest()


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def percentiles(values):
    values = sorted(values)
    return {str(p): values[(len(values) * p + 99) // 100 - 1] for p in (50, 95, 99, 100)}


def batch(connect, request, timeout, clients, count, fresh):
    def worker(client):
        rows = []
        for i in range(count if fresh else 1):
            start = time.monotonic_ns()
            with connect(timeout) as c:
                sock = c.sock
                endpoint = "%s:%d" % sock.getsockname()
                connected = time.monotonic_ns()
                for j in range(1 if fresh else count):
                    row = request(c)
                    end = time.monotonic_ns()
                    require(c.sock is sock and sock.fileno() >= 0, "lost HTTP connection")
                    rows.append(
                        dict(
                            row,
                            client=client,
                            seq=i + j,
                            endpoint=endpoint,
                            start_ns=start,
                            connected_ns=connected,
                            checked_ns=end,
                        )
                    )
                    start = end
        return rows

    start = time.monotonic_ns()
    with ThreadPoolExecutor(clients) as pool:
        results = list(pool.map(worker, range(clients)))
    end = time.monotonic_ns()
    rows = [row for group in results for row in group]
    duration = (end - start) / 1e9
    size = sum(row["bytes"] for row in rows)
    return dict(
        start_ns=start,
        end_ns=end,
        duration_s=duration,
        connections=clients * (count if fresh else 1),
        requests=len(rows),
        requests_per_second=len(rows) / duration,
        bytes=size,
        bytes_per_second=size / duration,
        latency_us=percentiles(row["latency_us"] for row in rows),
        through_check_us=percentiles((row["checked_ns"] - row["start_ns"]) // 1000 for row in rows),
        max_same_socket_completion_gap_ns=None
        if fresh
        else max(
            (b["checked_ns"] - a["checked_ns"] for group in results for a, b in zip(group, group[1:])),
            default=None,
        ),
        samples=rows,
    )


def registrations(log):
    waits = re.findall(
        rb"GLENDA:NGINX registered peer=\d+ tid=\d+ epoch=(\d+) serial=(\d+) target=(\d+)", log
    )
    require(len({w[:2] for w in waits}) == len(waits), "duplicate wait registration")
    return dict(observed=len(waits), by_target=dict(Counter(w[2].decode() for w in waits)))


def source_metrics(log):
    """Keep clocks local. Multiple MOVE operations and volume handoff can overlap."""
    moves = re.findall(rb"GLENDA:MOVE source retired without exit elapsed_ns=(\d+)", log)
    order = re.findall(rb"GLENDA:WEB retired pid=[23] tid=(\d+) logical_exit=false", log)
    costs = re.findall(rb"GLENDA:COST node=1 [^\r\n]+", log)
    latest = dict(re.findall(rb"(\w+)=(\d+)", costs[-1])) if costs else {}
    return dict(
        freeze_to_retire_ns=[int(t) for t in moves],
        by_tid_ns={k.decode(): int(v) for k, v in zip(order, moves)}
        if moves and len(set(order)) == len(order) == len(moves)
        else None,
        storage_totals={
            k: int(latest[k.encode()])
            for k in ("useful", "staged", "pause_ns", "review_ns", "dropped")
            if k.encode() in latest
        }
        or None,
    )


def account(log, sample, size, sendfile, fresh):
    accepts = re.findall(rb"GLENDA:NGINX accept pid=3 tid=3 tcp=(\d+) fd=\d+ peer=(\S+)", log)
    endpoints = [r["endpoint"] for r in sample["samples"] if fresh or not r["seq"]]
    require(
        len(accepts) == sample["connections"] == len({flow for flow, _ in accepts})
        and Counter(peer.decode() for _, peer in accepts) == Counter(endpoints),
        "server accept mismatch",
    )
    ops = re.findall(
        rb"GLENDA:NGINX F(9|12) pid=3 tid=([45]) fd=\d+ object=(\d+) inode=(\d+) offset=(\d+) bytes=(\d+)(?: tcp=(\d+))? errno=(\d+)",
        log,
    )
    extents, threads, retries = Counter(), Counter(), 0
    for method, tid, obj, inode, off, n, flow, err in ops:
        n = int(n)
        require(
            method == (b"12" if sendfile else b"9") and int(off) == extents[obj], "file method or offset"
        )
        require((n > 0 and err == b"0") or (n == 0 and err == b"11"), "file progress")
        extents[obj] += n
        threads[tid.decode()] += n
        retries += not n
    require(
        len(extents) == sample["requests"]
        and set(extents.values()) == {size}
        and sum(extents.values()) == sample["bytes"]
        and len({o[3] for o in ops}) == 1,
        "provider extent mismatch",
    )
    if sendfile:
        require({op[6] for op in ops} == {flow for flow, _ in accepts}, "F12 socket mismatch")
    return dict(
        accepts=len(accepts),
        provider_bytes_by_tid=dict(threads),
        again=retries,
        copy=dict(provider_staged_bytes_lower_bound=sum(extents.values()), all_layers_bytes=None),
        wait_registrations=registrations(log),
    )


def transition(events):
    if not events:
        return None
    stamp = {row["stage"]: row["client_ns"] for row in events}
    (stop,) = [r["acknowledgement"]["source_stop_ns"] for r in events if r["stage"] == "supervisor"]
    req, resp = [
        e["client_ns"]
        for e in events
        if e.get("connection") == "concurrent" and e["stage"] in ("request", "response")
    ]
    progress = [
        e["client_ns"]
        for e in events
        if e.get("connection") == "original" and e["stage"] in ("prefix", "resumed", "response")
    ]
    require(
        stamp["prefix"]
        <= req
        <= resp
        <= stamp["in_flight"]
        <= stop
        <= stamp["supervisor"]
        <= stamp["resumed"],
        "client clock order",
    )
    return dict(
        concurrent_request_ns=resp - req,
        client_barrier_ns=stamp["supervisor"] - stamp["in_flight"],
        to_source_stop_ns=stop - stamp["in_flight"],
        stop_to_read_ns=stamp["resumed"] - stop,
        paused_read_ns=stamp["resumed"] - stamp["prefix"],
        scheduler_pause_ns=None,
        longest_original_progress_gap_ns=max(b - a for a, b in zip(progress, progress[1:])),
    )


def write(folder, report):
    tmp = folder / "bench.json.tmp"
    tmp.write_text(json.dumps(report, indent=2) + "\n")
    tmp.replace(folder / "bench.json")


def measure(guests, result, connect, request, index, settled):
    opts = guests.opts
    folder = opts.report
    load = folder / "bench-load"
    load.mkdir()
    proof = result["nginx"]
    withdrawn = opts.web == 12
    config = (opts.web_root / "usr/local/nginx/conf/nginx.conf").read_bytes()
    (pool,) = re.findall(rb"thread_pool\s+files\s+threads=(\d+)", config)
    report = dict(
        status="blocked",
        arch=opts.arch,
        revision=os.getenv("GLENDA_REVISION"),
        simulation=True,
        qemu=result["qemu"],
        machine=guests.machine,
        phase=guests.phase,
        deployment="A-offline" if withdrawn else "A/B",
        web=opts.web,
        profile=opts.profile,
        dev_slice=opts.dev_slice,
        debug=opts.debug,
        nginx="1.30.9",
        pool=int(pool),
        sendfile=proof["sendfile"],
        index_bytes=len(index),
        index_sha256=sha(index),
        config_sha256=sha(config),
        binary_sha256=sha((opts.web_root / opts.arch / "init").read_bytes()),
        esp_sha256=result["esp"][guests.phase],
        cache="5 warmup requests; residency unknown",
        concurrency=opts.bench_concurrency,
        requests_per_client=opts.bench,
        transition=transition(proof.get("events")),
        batches={},
    )
    # Capture exact acceptance prefixes. stdout still goes to the open files.
    for path in guests.logs.values():
        (load / path.name).write_bytes(path.read_bytes())
    old = (load / guests.logs[2].name).read_bytes()
    report["source_metrics"] = source_metrics((load / guests.logs[1].name).read_bytes())
    report["acceptance_waits"] = registrations(old)
    offset = old.rfind(b"\n") + 1
    expected = proof["prefix"]
    tag = None
    write(folder, report)
    try:
        for label in ("warmup", "small_fresh", "keepalive"):
            fresh = label == "small_fresh"
            clients, count = (1, 5) if label == "warmup" else (opts.bench_concurrency, opts.bench)
            sample = batch(connect, request, opts.timeout, clients, count, fresh)
            for row in sample["samples"]:
                tag = tag or row["etag"]
                require(tag and tag == row["etag"] and row["sha256"] == sha(index), "file changed")
            expected += sample["bytes"]
            a, b, _, _ = settled(guests, expected, proof["sendfile"], withdrawn)
            require(
                a.count(b"GLENDA:FORK ") == 1
                and b"GLENDA:FORK " not in b
                and not re.search(rb"GLENDA:PROCESS exit|GLENDA:WEB uncertain", a + b),
                "worker changed",
            )
            end = b.rfind(b"\n") + 1
            window = b[offset:end]
            sample.update(
                log_B=[offset, end],
                log_sha256=sha(window),
                **account(window, sample, len(index), proof["sendfile"], fresh),
            )
            offset = end
            report["batches"][label] = sample
            write(folder, report)
            print(
                "Nginx", label, sample["requests_per_second"], "req/s", sample["latency_us"], flush=True
            )
    except (OSError, RuntimeError, http.client.HTTPException) as error:
        report.update(
            status="blocked" if isinstance(error, OSError) else "semantic_failure", error=str(error)
        )
        write(folder, report)


def finish(opts):
    folder = opts.report
    load = folder / "bench-load"
    report = json.loads((folder / "bench.json").read_text())
    # Guests have stopped. Keep complete serial output, restore the original
    # three-handshake evidence at the paths used by web_report.replay.
    for i in (1, 2, 3):
        name = f"{report['phase']}-{i}.log"
        path = folder / name
        with path.open("rb") as full:
            snap = (load / name).read_bytes()
            require(full.read(len(snap)) == snap, "serial log changed")
        (load / (name + ".full")).hardlink_to(path)
        (load / name).replace(path)
        (load / (name + ".full")).replace(load / name)
    if opts.web == 12:
        from web_report import replay

        replay(folder)
    if "error" in report:
        raise RuntimeError(report["error"])
    require(set(report["batches"]) == {"warmup", "small_fresh", "keepalive"}, "incomplete benchmark")
    report.update(
        status="simulation_pass", membership_sha256=sha((folder / "membership.json").read_bytes())
    )
    write(folder, report)


def failed(opts, error):
    path = opts.report / "bench.json"
    report = (
        json.loads(path.read_bytes())
        if path.exists()
        else dict(arch=opts.arch, web=opts.web, profile=opts.profile)
    )
    if "error" not in report:
        report.update(
            status="semantic_failure" if isinstance(error, RuntimeError) else "blocked", error=str(error)
        )
        write(opts.report, report)


def summarize(folder, singles):
    path = folder / "bench.json"
    if not path.exists():
        return dict(folder=str(folder), status="not_run")
    report = json.loads(path.read_bytes())
    report.update(folder=str(folder), report_sha256=sha(path.read_bytes()))
    if report["status"] != "simulation_pass":
        return report
    meta = (folder / "membership.json").read_bytes()
    require(sha(meta) == report["membership_sha256"], "membership changed")
    trial = json.loads(meta)
    source = (folder / f"{report['phase']}-1.log").read_bytes()
    metrics = source_metrics(source)
    require(report.get("source_metrics", metrics) == metrics, "source counters changed")
    report["source_metrics"] = metrics
    require(
        trial["arch"] == report["arch"]
        and trial["nginx"]["sendfile"] == report["sendfile"]
        and trial["esp"][report["phase"]] == report["esp_sha256"],
        "run identity mismatch",
    )
    if report["web"] == 12:
        from web_report import replay

        replay(folder)
        require(transition(trial["nginx"]["events"]) == report["transition"], "transition mismatch")
    else:
        from web_trace import check

        check(
            *((folder / f"{report['phase']}-{i}.log").read_bytes() for i in (1, 2)),
            report["sendfile"],
            False,
        )
    raw = (folder / "bench-load" / f"{report['phase']}-2.log").read_bytes()
    prefix = (folder / f"{report['phase']}-2.log").read_bytes()
    require(raw.startswith(prefix), "missing original serial output")
    offset = prefix.rfind(b"\n") + 1
    for label in ("warmup", "small_fresh", "keepalive"):
        sample = report["batches"][label]
        start, end = sample["log_B"]
        window = raw[start:end]
        require(
            offset == start < end <= len(raw) and sha(window) == sample["log_sha256"],
            "B log window mismatch",
        )
        offset = end
        for key, value in account(
            window, sample, report["index_bytes"], report["sendfile"], label == "small_fresh"
        ).items():
            require(sample[key] == value, "changed accounting: " + key)
        rows = sample.pop("samples")
        n = sample["requests"]
        elapsed = (sample["end_ns"] - sample["start_ns"]) / 1e9
        clients, count = (
            (1, 5) if label == "warmup" else (report["concurrency"], report["requests_per_client"])
        )
        fresh = label == "small_fresh"
        gaps = []
        for client in range(clients):
            group = rows[client * count : (client + 1) * count]
            require(
                len(group) == count
                and all(r["client"] == client and r["seq"] == seq for seq, r in enumerate(group))
                and len({(r["endpoint"], r["connected_ns"]) for r in group}) == (count if fresh else 1),
                "client connection sequence mismatch",
            )
            if not fresh:
                gaps.extend(b["checked_ns"] - a["checked_ns"] for a, b in zip(group, group[1:]))
        require(
            n == len(rows) == clients * count
            and sample["connections"] == (n if fresh else clients)
            and sample["max_same_socket_completion_gap_ns"] == max(gaps, default=None)
            and all(
                r["sha256"] == report["index_sha256"]
                and r["bytes"] == report["index_bytes"]
                and r["status"] == 200
                and sample["start_ns"] <= r["start_ns"] <= r["checked_ns"] <= sample["end_ns"]
                and sample["start_ns"] <= r["connected_ns"] <= r["checked_ns"]
                and 0 <= r["latency_us"] <= (r["checked_ns"] - r["start_ns"]) // 1000
                for r in rows
            )
            and sample["latency_us"] == percentiles(r["latency_us"] for r in rows)
            and sample["through_check_us"]
            == percentiles((r["checked_ns"] - r["start_ns"]) // 1000 for r in rows)
            and sample["duration_s"] == elapsed
            and sample["requests_per_second"] == n / elapsed
            and sample["bytes_per_second"] == sample["bytes"] / elapsed,
            "HTTP statistics mismatch",
        )
    report["same_arch_single"] = []
    current = report["batches"]["keepalive"]
    for path in singles:
        data = path.read_bytes()
        base = json.loads(data)
        require(base["mode"] == "bench", "expected native HTTP benchmark report")
        if (
            base["sendfile_requested"] != report["sendfile"]
            or base["pool"] != report["pool"]
            or base["nginx"] != report["nginx"]
        ):
            continue
        arch = report["arch"]
        if arch in base["errors"]:
            report["same_arch_single"].append(dict(path=str(path), error=base["errors"][arch]))
        elif arch in base["boots"]:
            row = base["boots"][arch]
            if (
                all(row[k] == current[k] for k in ("requests", "connections", "bytes"))
                and row["warmup_requests"] == 5
            ):
                report["same_arch_single"].append(
                    dict(
                        path=str(path),
                        sha256=sha(data),
                        esp_sha256=base["esp_sha256"],
                        guest_cpus=base["guest_cpus"],
                        keepalive=row,
                    )
                )
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("trials", nargs="+", type=Path)
    parser.add_argument(
        "--single",
        type=Path,
        action="append",
        default=[],
        help="native http_check --mode bench report.json",
    )
    opts = parser.parse_args()
    summary = [summarize(folder, opts.single) for folder in opts.trials]
    print(json.dumps(summary, indent=2))
    if any(row["status"] != "simulation_pass" for row in summary):
        raise SystemExit(1)
