"""Conservation and capacity checks for both halves of each SMP queue."""

import re

from run import check


def records(lines, kind, fields, online):
    prefix = f"GLENDA:CPU_{kind} "
    pattern = prefix + "cpu=(\\d+) " + " ".join(name + r"=(\d+)" for name in fields.split())
    rows = {}
    for line in lines:
        if not line.startswith(prefix):
            continue
        match = re.fullmatch(pattern, line)
        check(match, f"malformed {kind} record")
        cpu, *values = map(int, match.groups())
        check(cpu in online and cpu not in rows and max(values) < 1 << 64, f"invalid {kind} CPU")
        rows[cpu] = dict(zip(fields.split(), values))
    check(rows.keys() == online, f"incomplete {kind} CPU set")
    return rows


def drain(lines, online, depth, batch):
    completion = records(lines, "COMPLETIONS", "turns drained remote batch high dwell_ns limit", online)
    queue = records(lines, "QUEUE", "high deferred", online)
    counters = records(lines, "DRAIN", "issued posted received discarded", online)
    result = []
    for cpu in sorted(online):
        q, c, v = queue[cpu], completion[cpu], counters[cpu]
        check(v["issued"] == v["posted"] == v["received"] >= v["discarded"], "unbalanced receipts")
        check(c["high"] <= q["high"] <= depth and (c["high"] > 0) == (v["posted"] > 0),
              "queue capacity")
        check(c["remote"] <= c["drained"] and (len(online) > 1 or c["remote"] == 0),
              "invalid remote receipt")
        check(c["limit"] == batch and c["batch"] <= batch and (c["turns"] > 0) == (c["batch"] > 0)
              and c["turns"] <= c["drained"] <= c["turns"] * c["batch"]
              and c["batch"] <= c["drained"], "unbounded service turn")
        result.append(dict(cpu=cpu, **v, **c, work_high=q["high"], deferred=q["deferred"]))
    check(sum(v["drained"] for v in result) == sum(v["received"] - v["discarded"] for v in result),
          "lost completion between cores")
    check(sum(v["received"] for v in result) > 0, "empty run")
    return result


def default_refill(lines, cpus, *, legacy=False):
    rows = [s for s in lines if s.startswith("GLENDA:CPU_AUTO_REFILL")]
    if legacy and not rows:
        return 1
    limit = min(cpus, 4)
    check(rows == [f"GLENDA:CPU_AUTO_REFILL limit={limit}"], "wrong online CPU limit")
    return limit


def refill(lines, expected, services):
    rows = [line for line in lines if line.startswith("GLENDA:CPU_REFILL")]
    check(len(rows) == 1, "missing or duplicate refill report")
    m = re.fullmatch(r"GLENDA:CPU_REFILL limit=(\d+) attempts=(\d+) accepted=(\d+) peak=(\d+)", rows[0])
    check(m, "malformed refill report")
    limit, attempts, accepted, peak = map(int, m.groups())
    check(1 <= limit <= 8 and limit == expected and accepted <= attempts < services and
          ((attempts == 0 and peak == 0) or 2 <= peak <= min(limit, attempts + 1)),
          "invalid supplemental selections")
    return dict(limit=limit, attempts=attempts, accepted=accepted, peak=peak)
