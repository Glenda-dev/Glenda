#!/usr/bin/env python3
"""Replay the SMP rotation matrix and publish just the measurements and digests."""
import argparse
from collections import defaultdict
import json
from pathlib import Path
import re
from statistics import median
import sys

sys.dont_write_bytecode = True
import wide  # noqa: E402
from run import check, digest  # noqa: E402


def mutations(lines):
    def row(prefix, occurrence=0):
        return [s for s in lines if s.startswith(prefix)][occurrence]

    def replace(old, new):
        check(old != new, f"ineffective mutation to {old}")
        result = lines.copy()
        result[lines.index(old)] = new
        return result

    thread, total = row("SMP_ROTATE "), row("SMP_ROTATED ")
    yield replace(thread, "")
    yield replace(thread, re.sub(r" \d+$", " 0", thread))
    yield replace(total, re.sub(r"^SMP_ROTATED (\d+) \d+", r"SMP_ROTATED \1 0", total))
    yield lines + [total]
    yield replace(row("GLENDA:CPU_DRAIN "), "")
    yield replace(row("GLENDA:CPU_RETIRED "), "")
    yield replace(row("GLENDA:CPU_WORK "), re.sub(r" dispatch=\d+", " dispatch=0", row("GLENDA:CPU_WORK ")))
    yield replace(row("GLENDA:CPU_REFILL "), re.sub(r" limit=\d+", " limit=0", row("GLENDA:CPU_REFILL ")))
    yield lines + ["GLENDA:FLUSH status=-5"]
    yield lines + ["GLENDA:BLOCK_ERROR"]
    span = row("GLENDA:CPU_SPAN ")
    yield lines + [span]
    yield replace(span, re.sub(r" root=\S+", " root=0x1", span))
    yield replace(span, re.sub(r" decision=\d+", " decision=1", span))
    yield replace(span, re.sub(r" end=\d+", " end=0", span))
    yield replace(span, re.sub(r" tid=\d+", " tid=4294967296", span))
    if sum(s.startswith("SMP_ROTATE ") for s in lines) > 1:
        yield replace(row("SMP_ROTATE ", 1), thread)
        yield replace(thread, re.sub(r"^SMP_ROTATE 0 (\d+) 0 1 ", r"SMP_ROTATE 0 \1 0 0 ", thread))
    if sum(s.startswith("GLENDA:CPU_SPAN ") for s in lines) > 1:
        peer = row("GLENDA:CPU_SPAN ", 1)
        for field in ("slot", "cpu", "tid", "decision"):
            pattern = rf" {field}=\d+"
            yield replace(peer, re.sub(pattern, re.search(pattern, span)[0], peer))
        # Both intervals remain non-empty but have no common tick.
        start = int(re.search(r" end=(\d+)", span)[1])
        yield replace(peer, re.sub(r" start=\d+ end=\d+", f" start={start} end={start+1}", peer))
        root = int(re.search(r" root=(0x\w+)", span)[1], 0)
        yield replace(peer, re.sub(r" root=\S+", f" root={root+4096:#x}", peer))


def reject(lines, arch, n, limit):
    count = 0
    for bad in mutations(lines):
        try:
            wide.parse(bad, arch, n, limit)
        except RuntimeError:
            count += 1
        else:
            raise RuntimeError(f"invalid {arch} {n}/{limit} rotation accepted at case {count}")
    return count


def compact(folder):
    report = wide.replay(folder)
    source = folder / "summary.json"
    check(source.read_text() == json.dumps(report, indent=2) + "\n", "changed rotation evidence")
    meta = report["inputs"]
    grouped = defaultdict(list)
    rejected = 0
    for row in report["runs"]:
        n, limit = row["cpus"], row["limit"]
        log = folder / f"{row['trial']}-{n}-{limit}.log"
        rejected += reject(log.read_text(errors="replace").splitlines(), meta["arch"], n, limit)
        grouped[n, limit].append(row)
    rows = []
    for n, limit in sorted(grouped, key=lambda k: (k[0], wide.LIMITS.index(k[1]))):
        runs = grouped[n, limit]
        check([r["trial"] for r in runs] == list(range(meta["rounds"])), "incomplete trials")
        rows.append(dict(cpus=n, limit=limit,
                         width=[r["width"] for r in runs],
                         common_ticks=[r["common_ticks"] for r in runs],
                         executors=[r["executors"] for r in runs],
                         guest_ns=[r["guest_ns"] for r in runs],
                         median_guest_ns=median(r["guest_ns"] for r in runs),
                         remote=sum(r["remote"] for r in runs), issued=sum(r["issued"] for r in runs),
                         extra=sum(r["refill"]["accepted"] for r in runs),
                         attempts=sum(r["refill"]["attempts"] for r in runs)))
    return dict(inputs=meta, summary=digest(source), boots=len(report["runs"]),
                rejected=rejected, rows=rows)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("folders", nargs="+", type=Path)
    args = p.parse_args()
    result = {}
    common = None
    for folder in args.folders:
        record = compact(folder)
        inputs = record["inputs"]
        identity = [inputs.get(k) for k in ("image", "source", "limits", "cpus", "rounds", "order")]
        if common is None:
            common = identity
        check(identity == common and inputs["arch"] not in result, "mixed or repeated experiment")
        result[inputs["arch"]] = record
    print(json.dumps(dict(sorted(result.items())), indent=2))


if __name__ == "__main__":
    main()
