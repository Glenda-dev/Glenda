"""Strict replay of fixed-work Linux Persona trials, including their raw timestamps."""

from collections import defaultdict
from math import gcd
import re
from statistics import median

from run import check, check_amd64_aps, check_loongarch_aps, check_remote_calls, digest
from receipts import default_refill, drain, records, refill

WORK = {"gettid": 1, "gettid_x8": 8, "getuid": 1, "handoff": 1}
WORKERS, SAMPLES, WARM = 8, 128, 16
TOTAL = 2 * WORKERS * SAMPLES * sum(WORK.values())


def tails(xs):
    """Nearest rank on the empirical CDF. No interpolation at the last sample."""
    x = sorted(xs)
    return {label: x[(len(x) * k + 999) // 1000 - 1]
            for label, k in (("p50", 500), ("p99", 990), ("p999", 999))}


def options(mode):
    return tuple(arg for enabled, arg in (
        (mode.startswith("off"), "glenda.smp.local=off"),
        (mode.startswith("fill"), f"glenda.smp.refill={mode[4:5]}"),
        (mode == "base2", "glenda.smp.values=off"),
        (mode == "single2", "glenda.smp.batch=1"),
        (mode == "retry2", "glenda.smp.wake=off"),
        (mode == "resume2", "glenda.smp.wake=resume"),
        (mode == "fair2", "glenda.smp.wake=fair"),
        (mode in ("work2", "both2"), "glenda.smp.order=work"),
        (mode == "service2", "glenda.smp.order=service"),
        (mode in ("negative2", "both2"), "glenda.smp.negative=on"),
        (mode == "ordinary2", "glenda.smp.negative=off"),
        (mode == "each2", "glenda.smp.notify=each"),
        (mode == "tick2", "glenda.smp.idle=tick"),
        (mode == "poll20-2", "glenda.smp.poll_us=20"),
        (mode == "poll80-2", "glenda.smp.poll_us=80"),
        (mode.endswith("1"), "glenda.smp.depth=1")) if enabled)


def counters(lines, cpus, mode, legacy):
    totals = defaultdict(int)
    result = []
    specs = dict(WORK="entries calls services dispatch timers",
                 TIME="user_ns system_ns idle_ns policy_wait_ns idle_ipi user_ipi")
    stamp = [s for s in lines if s.startswith("GLENDA:CPU_MODE ")]
    if legacy:
        check(mode == "on2" and not stamp and
              not any(s.startswith("GLENDA:CPU_QUEUE ") for s in lines), "incorrect legacy mode")
    else:
        specs["QUEUE"] = "high deferred"
        local = int(not mode.startswith("off"))
        check(stamp == [f"GLENDA:CPU_MODE local={local} depth={mode[-1]}"], "mode mismatch")
    for cpu in range(cpus):
        row = {}
        for prefix, fields in specs.items():
            marker = f"GLENDA:CPU_{prefix} "
            records = [s for s in lines if s.startswith(marker)]
            pattern = marker + f"cpu={cpu} " + " ".join(f + r"=(\d+)" for f in fields.split())
            matches = [m for s in records if (m := re.fullmatch(pattern, s))]
            check(len(records) == cpus and len(matches) == 1, f"invalid {prefix} counters")
            for key, value in zip(fields.split(), matches[0].groups()):
                row[key] = int(value)
                totals[key] += int(value)
        check(row["calls"] <= row["entries"] and row["timers"] <= row["entries"],
              "inconsistent entry count")
        if not legacy:
            check(row["high"] <= int(mode[-1]), "queue depth exceeded")
        result.append(row)
    check(bool(totals["calls"]) != mode.startswith("off") and totals["services"] > 0,
          "missing local or shared service evidence")
    busy = totals["user_ns"] + totals["system_ns"]
    check(busy > 0, "no user or system time")
    # Whole-window counters include warming, thread lifecycle, stamps and reporting.
    return dict(by_cpu=result, cpu_ns=busy, ipi=totals["idle_ipi"] + totals["user_ipi"],
                policy_wait_ns=totals["policy_wait_ns"], local=totals["calls"],
                services=totals["services"],
                max_queue=None if legacy else max(r["high"] for r in result),
                deferred=None if legacy else totals["deferred"])


def intervals(lines, online, channels, accounting, checked):
    bounds = records(lines, "BOUND", "checked turn_ns local_ns", online)
    has_checks = any(s.startswith("GLENDA:CPU_AUDIT ") for s in lines)
    check(checked is None or has_checks == checked, "wrong scheduler audit build")
    audit = (records(lines, "AUDIT", "service permits lookups active", online)
             if has_checks else {})
    for cpu, limits in bounds.items():
        row, work = channels[cpu], accounting[cpu]
        check(limits["checked"] == int(has_checks), "mismatched scheduler audit mode")
        check(max(limits["turn_ns"], limits["local_ns"]) <= work["system_ns"],
              "interval exceeds CPU accounting")
        check((row["turns"] != 0 or limits["turn_ns"] == 0)
              and (work["dispatch"] != 0 or limits["local_ns"] == 0),
              "interval without activity")
        row.update(limits)
        if has_checks:
            loans = audit[cpu]
            check(loans["active"] == 0 and work["dispatch"] <= loans["permits"] <= row["issued"]
                  and loans["lookups"] <= 2 * work["entries"]
                  and row["drained"] <= loans["service"] <= row["drained"] + 1,
                  "inconsistent audited grants")
            row.update(loans)
    if has_checks:
        check(sum(r["service"] - r["drained"] for r in channels) == 1,
              "expected exactly one initial service entry")
    check(max(r["turn_ns"] for r in channels) > 0
          and max(r["local_ns"] for r in channels) > 0, "missing scheduler intervals")


def inspect(log, arch, cpus, mode, legacy=False, require_wake=False, require_notify=False,
            checked=None, token_only=False):
    lines = log.read_text(errors="replace").splitlines()
    if arch == "x86_64":
        check_amd64_aps(lines, cpus, log)
    if arch == "loongarch64":
        check_loongarch_aps(lines, cpus)
    check_remote_calls(lines, cpus, log)
    check(sum(s.startswith("root=") and s.endswith(f" cpus={cpus}") for s in lines) == 1,
          "wrong CPU count")
    check(not any(re.search("panic|GLENDA:FAIL|GLENDA:FATAL", s, re.I) for s in lines),
          "guest failure")
    rows = [s for s in lines if s.startswith("SMP_")]
    check(len(rows) == 2 + 2 * WORKERS * len(WORK), "missing or duplicate rows")
    exit_rows = [s for s in lines if s.startswith("GLENDA:TRACE t=1 a=1003 ")]
    check(len(exit_rows) == 1 and re.fullmatch(
        r"GLENDA:TRACE t=1 a=1003 b=0x1 c=0x0 d=0x[0-9a-f]+", exit_rows[0]), "bad exit")
    markers = [f"GLENDA:DISPATCH_SET cpus={cpus} first=0 offline=256", rows[0],
               f"SMP_DONE {WORKERS} 8 {TOTAL}", exit_rows[0],
               f"GLENDA:CPU_RETIRED count={cpus}", "GLENDA:FLUSH status=0",
               "GLENDA:ENVIRONMENT_REAPED"]
    check(rows[-1] == markers[2] and all(lines.count(s) == 1 for s in markers)
          and sorted(markers, key=lines.index) == markers, "completion or retirement order")
    check(rows[0].startswith("SMP_CLOCK 16 128 8 "), "unexpected calibration")
    probe = list(map(int, rows[0].split()[4:]))
    check(len(probe) == SAMPLES and min(probe) >= 0 and max(probe) > 0, "no clock progress")
    tick = gcd(*probe)
    clock = dict(ns=tails(probe), min_positive_ns=min(v for v in probe if v),
                 zeros=probe.count(0), observed_gcd_ns=tick)
    data = {name: {} for name in WORK}
    raw = {}
    previous = 0
    for op in range(8):
        name = list(WORK)[op % 4]
        timed = op >= 4
        group = []
        samples = []
        for i in range(WORKERS):
            line = rows[1 + op * WORKERS + i]
            check(line.startswith(f"SMP_ROW {op} {i} "), "bad worker order")
            words = list(map(int, line.split()[3:]))
            check(len(words) == 11 + SAMPLES * int(timed)
                  and all(0 <= v < 1 << 64 for v in words), "invalid row")
            wall, first, last, tid, src, dst, waited, woken, again, intr, retry = words[:11]
            check(previous <= wall <= first < last and (timed or first == wall) and
                  tid > 0 and max(src, dst) < cpus, "bad timestamps or CPU identity")
            check(sum(words[11:]) <= last - first, "sample time exceeds worker time")
            if name != "handoff":
                check(not any(words[6:11]), "futex statistics on non-futex work")
            check(woken <= SAMPLES and retry <= waited and waited <= SAMPLES + retry,
                  "impossible wait count")
            samples.extend(words[11:])
            group.append(words[:11])
        check(len({r[0] for r in group}) == 1 and len({r[3] for r in group}) == WORKERS,
              "inconsistent epoch or duplicate worker")
        previous = max(r[2] for r in group)
        elapsed = previous - group[0][0]
        completions = WORKERS * SAMPLES * WORK[name]
        stats = dict(elapsed_ns=elapsed, completed=completions,
                     endpoint_cpu_changes=sum(r[4] != r[5] for r in group))
        if name == "handoff":
            check(all(r[6] == group[i ^ 1][7] for i, r in enumerate(group)),
                  "unmatched wake receipt")
            # The original comparison requires a real wake in *each*
            # pass. A separate token-only experiment measures the exact
            # same turns without claiming the peer necessarily slept.
            if not token_only:
                check(sum(r[7] for r in group) > 0, "no actual futex wake")
            stats.update(wakes=sum(r[7] for r in group), eagain=sum(r[8] for r in group),
                         eintr=sum(r[9] for r in group), rechecks=sum(r[10] for r in group))
        if timed:
            raw[name] = samples
            stats.update(latency_ns=tails(samples), zero_samples=samples.count(0),
                         at_or_below_probe_median=sum(v <= clock["ns"]["p50"] for v in samples))
        else:
            stats.update(per_s=completions * 1e9 / elapsed)
        data[name]["timed" if timed else "throughput"] = stats
    window = counters(lines, cpus, mode, legacy)
    if require_wake:
        check(any(s.startswith("GLENDA:CPU_WAKE ") for s in lines), "missing wake counters")
    if require_notify:
        check(any(s.startswith("GLENDA:CPU_NOTIFY ") for s in lines), "missing notifications")
    if any(s.startswith("GLENDA:CPU_SERVICE ") for s in lines) or mode not in ("on1", "on2", "off1", "off2"):
        online = set(range(cpus))
        batch = 1 if mode == "single2" else 4
        poll = {"poll20-2": 20, "poll80-2": 80}.get(mode, 0)
        values = int(not mode.startswith("off") and mode != "base2")
        service = [s for s in lines if s.startswith("GLENDA:CPU_SERVICE ")]
        check(service == [f"GLENDA:CPU_SERVICE batch={batch} values={values} poll_us={poll}"],
              "wrong CPU service parameters")
        channels = drain(lines, online, int(mode[-1]), batch)
        polls = records(lines, "POLL", "polls hits spin_ns values", online)
        for cpu, p in polls.items():
            check(p["hits"] <= p["polls"] and (poll or p["polls"] == p["spin_ns"] == 0)
                  and p["values"] <= window["by_cpu"][cpu]["calls"], "impossible CPU poll")
            channels[cpu].update(p)
        check(bool(sum(p["values"] for p in polls.values())) == bool(values),
              "wrong immediate service path")
        if mode in ("retry2", "resume2", "fair2") or any(s.startswith("GLENDA:CPU_WAKE ") for s in lines):
            flags = {"retry2": 0, "resume2": 1, "fair2": 7}.get(mode, 3)
            wakes = records(lines, "WAKE", "mode direct notified changed", online)
            for cpu, w in wakes.items():
                check(w["mode"] == flags and max(w["direct"], w["notified"], w["changed"])
                      <= window["by_cpu"][cpu]["services"], "wrong wake mode or count")
                channels[cpu].update(w)
            check(bool(sum(w["direct"] for w in wakes.values())) == bool(flags & 1)
                  and bool(sum(w["notified"] for w in wakes.values())) ==
                  bool(flags & 2 and cpus * int(mode[-1]) > 1), "wrong wake route")
        if mode in ("each2", "tick2") or any(s.startswith("GLENDA:CPU_NOTIFY ") for s in lines):
            bells = records(lines, "NOTIFY", "tickless merge parks sent merged", online)
            for cpu, bell in bells.items():
                check(bell["tickless"] == int(mode != "tick2")
                      and bell["merge"] == int(mode != "each2")
                      and (bell["merge"] or bell["merged"] == 0)
                      and (cpus > 1 or bell["merged"] == bell["sent"] == 0),
                      "invalid notification mode")
                channels[cpu].update(bell)
            bound = 2 * sum(c["received"] for c in channels)
            check(sum(b["sent"] + b["merged"] for b in bells.values()) <= bound,
                  "more normal notifications than permits and turns")
        if checked is not None or any(s.startswith(("GLENDA:CPU_BOUND ", "GLENDA:CPU_AUDIT "))
                                      for s in lines):
            intervals(lines, online, channels, window["by_cpu"], checked)
        if mode in ("negative2", "ordinary2", "both2") or any(s.startswith("GLENDA:CPU_INTEREST ")
                                                      for s in lines):
            demand = records(lines, "INTEREST", "enabled empty possible", online)
            for cpu, record in demand.items():
                check(record["enabled"] == int(mode in ("negative2", "both2")) and
                      record["empty"] <= window["by_cpu"][cpu]["calls"] and
                      record["possible"] <= window["by_cpu"][cpu]["entries"] and
                      (record["enabled"] or record["empty"] == record["possible"] == 0),
                      "impossible negative lookup accounting")
                channels[cpu].update(record)
            if mode in ("negative2", "both2"):
                # A fully contended run can lack negative lookups.
                check(sum(r["possible"] + r["empty"] for r in demand.values()) > 0,
                      "missing negative lookup path")
        if mode in ("work2", "service2", "both2") or any(s.startswith(
                ("GLENDA:CPU_ORDER ", "GLENDA:CPU_ACCOUNT ")) for s in lines):
            accounting = records(lines, "ACCOUNT", "switches sleep_ticks idle_ticks wait_ticks", online)
            order = records(lines, "ORDER", "work preferred", online)
            for cpu, record in accounting.items():
                check(record["switches"] <= window["by_cpu"][cpu]["dispatch"] and
                      record["sleep_ticks"] == record["idle_ticks"] + record["wait_ticks"],
                      "bad idle or switch accounting")
                pick = order[cpu]
                check(pick["work"] == int(mode in ("work2", "both2")) and
                      pick["preferred"] <= channels[cpu]["issued"] and
                      (pick["work"] or pick["preferred"] == 0), "wrong dispatch preference")
                channels[cpu].update(record, **pick)
            check(sum(r["switches"] for r in accounting.values()) > 0, "no real switches")
        if mode.startswith("fill") or any(s.startswith("GLENDA:CPU_REFILL") for s in lines):
            limit = int(mode[4]) if mode.startswith("fill") else default_refill(lines, cpus, legacy=True)
            window["refill"] = refill(lines, limit, window["services"])
        window.update(channels=channels)
    elif checked is not None:
        raise RuntimeError("missing scheduler measurements")
    for key in ("ipi", "cpu_ns", "policy_wait_ns"):
        window[key + "_per_completion"] = window[key] / TOTAL
    row = dict(log=digest(log), mode=mode, cpus=cpus, clock=clock, window=window, work=data)
    return row, raw


def aggregate(trials):
    """Pool raw latencies, never average percentiles. Compare equal work only."""
    result = {}
    for mode, cpus in sorted(trials):
        group = trials[mode, cpus]
        key = f"{mode}-{cpus}"
        result[key] = {}
        for name, batch in WORK.items():
            loads = [d["work"][name]["throughput"] for d, _ in group]
            elapsed = median(x["elapsed_ns"] for x in loads)
            rates = [x["per_s"] for x in loads]
            samples = [v for _, raw in group for v in raw[name]]
            retry = sum(x.get("eagain", 0) + x.get("eintr", 0) + x.get("rechecks", 0)
                        for x in loads)
            done = sum(x["completed"] for x in loads)
            row = dict(batch=batch, runs=len(group), successes=done, failures=0, failure_rate=0,
                       retries=retry, retry_fraction=retry/(done+retry), median_ns=elapsed,
                       median_per_s=median(rates), rates_per_s=tails(rates),
                       latency_samples=len(samples), latency_ns=tails(samples),
                       zero_samples=samples.count(0))
            if (mode, 1) in trials:
                base = median(d["work"][name]["throughput"]["elapsed_ns"]
                              for d, _ in trials[mode, 1])
                row.update(speedup=base/elapsed, efficiency=base/elapsed/cpus)
            result[key][name] = row
    return result
