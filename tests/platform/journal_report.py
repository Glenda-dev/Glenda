#!/usr/bin/env python3
"""Replay ordered, matched four-CPU journal trials. Never boots a VM."""
import argparse
import hashlib
import re
import sys
from subprocess import TimeoutExpired
from pathlib import Path

sys.dont_write_bytecode = True
import runtime_report as runtime
from plic_runtime import check
from plic_journal import CASES, PAYLOAD, Once

LOAD = dict(commit_write="all", trace=True, load_rounds=1 << 25)
PROFILES = dict(ctrl=LOAD, load=dict(LOAD, refill=True), slow=dict(LOAD, refill=True, normal_write_iops=30),
                wb=dict(LOAD, refill=True, writeback=True), only=dict(writeback=True))
PROFILES["base"] = PROFILES["load"]
ARCHES = tuple(runtime.LABEL)


def sha(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def bind(inputs, name, arch):
    keys = {"image", "disk", "arch", *CASES}
    options = {k: v for k, v in inputs.items() if k not in keys}
    check(inputs["arch"] == arch and runtime.compact(options) == runtime.compact(PROFILES[name]),
          "wrong trial profile")
    for key in keys - {"arch"}:
        check(re.fullmatch("[a-f0-9]{64}", inputs[key]), "invalid digest")
    check(len({inputs[k] for k in CASES}) == len(CASES), "reused probe")


def filesystem(text, arch):
    lines = text.splitlines()
    passes = ["Checking inodes, blocks, and sizes", "Checking directory structure",
              "Checking directory connectivity", "Checking reference counts",
              "Checking group summary information"]
    check(len(lines) == 7 and re.fullmatch(r"e2fsck [\d.]+ \([^()]+\)", lines[0])
          and lines[1:6] == [f"Pass {i}: {p}" for i, p in enumerate(passes, 1)], "incomplete fsck")
    m = re.fullmatch(rf"alp-{arch}: (\d+)/(\d+) files \(\d+\.\d+% non-contiguous\), (\d+)/(\d+) blocks", lines[6])
    check(m and 0 < int(m[1]) <= int(m[2]) and 0 < int(m[3]) <= int(m[4]), "bad fsck volume")
    return list(map(int, m.groups()))


def records(lines, key, pattern):
    prefix = "GLENDA:" + key
    out = []
    for i, line in enumerate(lines):
        if line.startswith(prefix):
            match = re.fullmatch(prefix + " " + pattern, line)
            check(match, f"malformed {key}")
            out.append((i, *map(int, match.groups())))
    return out


def roles(lines, n):
    owners = records(lines, "IO_OWNER", r"ticket=(\d+) origin=(\d+) executor=(\d+) target=(\d+)")
    devices = records(lines, "IO_RECEIPT", r"ticket=(\d+) cpu=(\d+) op=\d+ offset=\d+ bytes=\d+ vectors=\d+ waits=\d+")
    check(len(owners) == n == len(devices) and n > 2, "missing ticket owner")
    workers = records(lines, "CPU_WORK", r"cpu=(\d+) entries=\d+ calls=\d+ services=(\d+) dispatch=\d+ timers=\d+")
    check(sorted(r[1] for r in workers) == list(range(4)), "missing service accounting")
    active = {cpu for _, cpu, services in workers if services}
    previous, routes = -1, {}
    for i, ((a, t, origin, executor, target), (b, ticket, cpu)) in enumerate(zip(owners, devices), 1):
        check(previous < a < b and i == t == ticket and target == cpu < 4, "unmatched device CPU")
        previous = b
        if i <= n - 2:
            # Both service callers have affinity mask 2. The service executor
            # can change independently. The fixed compute thread uses mask 8.
            check(origin == 1 and executor in active, "invalid service CPU")
            routes[t] = (origin, executor, target)
        else:
            check(origin == 256 and executor == target, "unmatched teardown")
    return routes


def permits(lines, enabled):
    (_, limit, attempts, accepted, peak), = records(
        lines, "CPU_REFILL", r"limit=(\d+) attempts=(\d+) accepted=(\d+) peak=(\d+)")
    check(limit == 4 and peak <= limit and accepted <= attempts
          and (enabled or not (attempts or accepted or peak)), "mismatched refill counters")
    return dict(attempts=attempts, accepted=accepted, peak=peak)


def terminal(lines, kind):
    check(not any(x.startswith(("GLENDA:FAIL", "GLENDA:FAULT", "GLENDA:IO_ERROR", "GLENDA:BLOCK_ERROR",
                               "GLENDA:STOP_FAILED", "GLENDA:IO_CANCEL_ERROR", "GLENDA:IO_REJECTED",
                               "GLENDA:IO_TIMEOUT", "qemu-system-")) for x in lines), "failed guest")
    check([x for x in lines if x.startswith("GLENDA:JOURNAL ")] == ["GLENDA:JOURNAL status=0"],
          "journal recovery failure")
    check(lines.count("GLENDA:ENVIRONMENT_REAPED") == lines.count("GLENDA:CPU_RETIRED count=4") == 1
          and lines.count("TEST_JOURNAL_OK") == int(kind != "CANCEL")
          and [x for x in lines if x.startswith("GLENDA:FLUSH")] == ["GLENDA:FLUSH status=0"] * 2,
          "incomplete guest exit")
    generation = runtime.epoch(lines)
    for line in lines:
        if line.startswith("GLENDA:IO_PENDING"):
            m = runtime.STAMP.fullmatch(line)
            check(m and int(m[5]) == generation, "wrong generation")
    if kind == "DEPENDENT":
        runtime.receipts(lines, True)
    else:
        check(not any(x.startswith("GLENDA:IO_STORED") for x in lines), "stray saved receipt")
    return generation


def retirement(lines, kind):
    (drain, live), = records(lines, "IO_DRAIN", r"reservations=\d+ withdrawn=\d+ completed=\d+ local=\d+ live=(\d+)")
    (end, failed), = records(lines, "IO_RETIRED", r"tickets=\d+ reads=1 writes=\d+ flushes=6 vectors=\d+ waits=\d+ failed=(\d+) zeroed=\d+")
    last = records(lines, "IO_RESUME", r"id=\d+ slot=2 tid=2 turns=\d+ leases=\d+ peers=\d+ overlap=\d+ cancel=(\d+) status=(-?\d+)")[-1]
    check(last[0] < drain < end and last[1] == int(kind == "CANCEL") and last[2] == live == failed == 0,
          "unretired device or failed exit")
    return dict(cancel=bool(last[1]), status=last[2], live=live, failed=failed)


def sample(out, arch, name):
    report = runtime.replay(out, arch, "journal")
    inputs, rows = report["inputs"], report["results"]
    bind(inputs, name, arch)
    check([r["case"] for r in rows] == list(CASES), "wrong case order")
    trial = dict(inputs_sha256=sha(out / "inputs.json"), summary_sha256=sha(out / "summary.json"), cases={})
    source = Path(runtime.__file__).with_name("plic_journal.c").read_bytes()
    for row in rows:
        kind = row["case"]
        here = out / kind
        runtime.check_probe(here, "probe", arch)
        defines = "#define MEASURE_WRITE\n#define FIXED_WORK\n" if kind == "NORMAL" and inputs.get("trace") else ""
        check((here / "probe.c").read_bytes() == (defines + f"#define {kind}\n").encode() + source
              and sha(here / "probe") == inputs[kind] and (here / "readback").read_bytes() == PAYLOAD,
              "probe or payload mismatch")
        log, fs = here / "console.log", here / "check.log"
        check(sha(log) == row["log"] and sha(fs) == row["fsck"], "changed case")
        lines = log.read_text(errors="replace").splitlines()
        routes = roles(lines, row["tickets"])
        refill = permits(lines, inputs.get("refill", False))
        trial["cases"][kind] = dict(log=row["log"], fsck=row["fsck"], readback=sha(here / "readback"),
                                     volume=filesystem(fs.read_text(), arch), epoch=terminal(lines, kind),
                                     tickets=row["tickets"], refill=refill, **retirement(lines, kind))
        if kind != "NORMAL":
            continue
        timing = row.get("timing", {})
        trial.update(total_ns=timing.get("total_ns"), shared_ns=timing.get("shared_ns"), hz=timing.get("hz"),
                     ranges=row.get("writeback", {}).get("ranges", 0), windows=[])
        for w in timing.get("windows", []):
            origin, service, device = routes[w["ticket"]]
            check(device == w["cpu"] != service and 0 <= w["shared_ticks"] <= w["ticks"]
                  and (device != 3 or w["shared_ticks"] == 0), "invalid overlap")
            trial["windows"].append(dict(**w, origin=origin, executor=service))
        if not timing:
            trial["routes"] = [dict(ticket=t, origin=o, executor=e, cpu=c) for t, (o, e, c) in routes.items()]
    return inputs, trial


def aggregate(series, arches=ARCHES, image=None, roots=None):
    media, probes, seen, groups = {}, {}, set(), []
    expected = sha(image) if image else None
    for name, prefixes in series:
        check(name in PROFILES and prefixes and all(PROFILES[name] != g["options"] for g in groups),
              "missing or repeated profile")
        group = dict(profile=name, options=PROFILES[name], rounds=[])
        for prefix in prefixes:
            run = {}
            for arch in arches:
                path = Path(prefix)
                if not (path / "inputs.json").is_file():
                    path = Path(f"{prefix}-journal-{arch}")
                inputs, trial = sample(path, arch, name)
                if expected is None:
                    expected = inputs["image"]
                check(inputs["image"] == expected, "mixed boot images")
                if arch not in media:
                    media[arch] = sha(roots / arch / "base.ext4") if roots else inputs["disk"]
                check(media[arch] == inputs["disk"], "mixed root volumes")
                spec = probes.setdefault(arch, {})
                for kind, case in trial["cases"].items():
                    key = "FIXED_WORK" if kind == "NORMAL" and inputs.get("trace") else kind
                    check(spec.setdefault(key, inputs[kind]) == inputs[kind], "mixed probe builds")
                    check(case["log"] not in seen, "repeated console evidence")
                    seen.add(case["log"])
                run[arch] = trial
            group["rounds"].append(run)
        groups.append(group)
    check(groups and media, "empty journal run")
    return dict(version=1, image=expected, disks=media, probes=probes, groups=groups)


def main():
    p = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    p.add_argument("--series", nargs="+", action="append", required=True, metavar="PROFILE_OR_PREFIX",
                   help="ctrl|load|slow|base|wb|only followed by ordered prefixes or single-ISA case directories")
    p.add_argument("--arch", action=Once, choices=ARCHES, help="default is all four architectures")
    p.add_argument("--image", action=Once, type=Path, help="also hash the original boot image")
    p.add_argument("--roots", action=Once, type=Path, help="also hash ARCH/base.ext4 below this directory")
    p.add_argument("--replay", action=Once, type=Path, help="compare with an existing aggregate")
    args = p.parse_args()
    try:
        data = aggregate([(name, paths) for name, *paths in args.series],
                         [args.arch] if args.arch else ARCHES, args.image, args.roots)
        actual = runtime.compact(data)
        if args.replay:
            check(actual == runtime.compact(runtime.load(args.replay.read_bytes())), "changed aggregate")
        print(actual)
    except (RuntimeError, TimeoutExpired, OSError, KeyError, TypeError, ValueError, IndexError) as exc:
        p.error(str(exc) if isinstance(exc, RuntimeError) else "incomplete or malformed journal evidence")


if __name__ == "__main__":
    main()
