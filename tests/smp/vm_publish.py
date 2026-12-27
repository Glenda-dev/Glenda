"""Pair two bootable images under fixed same-root, process and exec edits."""
import argparse
import json
from pathlib import Path
import re
import statistics
import sys
import tempfile

sys.dont_write_bytecode = True
from receipts import drain, records  # noqa: E402
from run import (BASE, HERE, MACHINES, build, check, check_amd64_aps,  # noqa: E402
                 check_loongarch_aps, check_remote_calls, digest, launch)

SOURCE = HERE / "vm_publish.c"
MODES = ("threads", "processes", "exec")
ORDER = ("before", "after", "after", "before", "after", "before", "before", "after")


def observations(lines):
    samples = {name: [] for name in MODES}
    rows = [line for line in lines if line.startswith("VM_PUBLISH")]
    check(len(rows) == 18, "incomplete workload")
    for i in range(6):
        for j in range(3):
            mode = 2 - j if i % 2 else j
            m = re.fullmatch(rf"VM_PUBLISH {mode} {i} ([1-9]\d*)", rows[i * 3 + j])
            check(m and int(m[1]) < 1 << 64, "workload order or duration")
            samples[MODES[mode]].append(int(m[1]))
    return samples


def count(lines, key):
    fields = [s for s in lines if s.startswith("GLENDA:" + key)]
    check(len(fields) == 1, key + " multiplicity")
    value = re.fullmatch("GLENDA:" + key + r"=([1-9]\d*)", fields[0])
    check(value and int(value[1]) < 1 << 64, key + " count")
    return int(value[1])


def parse(log, arch, cpus):
    lines = log.read_text(errors="replace").splitlines()
    if arch == "x86_64":
        check_amd64_aps(lines, cpus, log)
    if arch == "loongarch64":
        check_loongarch_aps(lines, cpus)
    check_remote_calls(lines, cpus, log)
    check(not any(re.search(r"panic|errno=|GLENDA:(FAIL|EXCEPTION|FATAL)", line, re.I)
                  for line in lines), "publication failure")
    done = [line for line in lines if line.startswith("GLENDA:TRACE t=1 a=1003 ")]
    check(len(done) == 1 and re.fullmatch(r"GLENDA:TRACE t=1 a=1003 b=0x1 c=0x0 d=0x[0-9a-f]+",
                                          done[0]), "init failed")
    order = [f"GLENDA:DISPATCH_SET cpus={cpus} first=0 offline=256",
             "GLENDA:CPU_MODE local=1 depth=2", "GLENDA:CPU_SERVICE batch=4 values=1 poll_us=0",
             *[line for line in lines if line.startswith("VM_PUBLISH")], done[0],
             f"GLENDA:CPU_RETIRED count={cpus}", "GLENDA:FLUSH status=0", "GLENDA:ENVIRONMENT_REAPED"]
    check(all(lines.count(s) == 1 for s in order) and sorted(order, key=lines.index) == order,
          "publication lifecycle")
    online = set(range(cpus))
    channels = drain(lines, online, 2, 4)
    check(not any(row["discarded"] for row in channels), "discarded permit")
    overlap = count(lines, "CPU_OVERLAP width")
    check(2 <= overlap <= cpus, "missing concurrent execution")
    timing = records(lines, "TIME", "user_ns system_ns idle_ns policy_wait_ns idle_ipi user_ipi", online)
    work = records(lines, "WORK", "entries calls services dispatch timers", online)
    totals = {key: sum(row[key] for row in table.values())
              for table in (timing, work) for key in table[0]}
    return dict(serial=digest(log), duration_ns=observations(lines), overlap=overlap,
                cow=count(lines, "USER_COW faults"), returned=count(lines, "MEMORY_RETURNED bytes"),
                totals=totals)


def compare(directory, meta):
    arch = meta["arch"]
    if "image" in meta:
        return dict(inputs=meta, result=parse(directory / "functional.log", arch, 4))
    result = {}
    captures = set()
    for n in (4, 8):
        runs = []
        for i, side in enumerate(ORDER):
            row = parse(directory / f"{n}-{i}-{side}.log", arch, n)
            check(row["serial"] not in captures, "repeated capture")
            captures.add(row["serial"])
            runs.append(row)
        mean = {side: {name: round(statistics.mean(
            t for k, row in enumerate(runs) if ORDER[k] == side for t in row["duration_ns"][name][1:]
        )) for name in MODES} for side in set(ORDER)}
        result[str(n)] = dict(order=list(ORDER), runs=runs, mean_ns=mean)
    return dict(inputs=meta, results=result)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=MACHINES, default="x86_64")
    for name in ("before", "after", "image", "root", "sysroot", "report", "replay"):
        parser.add_argument("--" + name, type=Path)
    args = parser.parse_args()
    if args.replay:
        saved = json.loads((args.replay / "report.json").read_bytes())
        meta = saved["inputs"]
        check(meta["arch"] in MACHINES and meta["source"] == digest(SOURCE) and
              ("image" in meta or meta["before"] != meta["after"]), "invalid inputs")
        for key in ("before", "after", "image", "root"):
            value = getattr(args, key)
            if value:
                check(key in meta and digest(value) == meta[key], "different " + key)
        check(saved == compare(args.replay, meta), "changed evidence")
        return
    single = args.image and not (args.before or args.after)
    if not args.report or not (single or args.before and args.after and not args.image):
        parser.error("supply --report with --image or with --before and --after, or use --replay")
    root = args.root or BASE / args.arch / "base.ext4"
    sysroot = args.sysroot or BASE / args.arch / "probe-sysroot"
    args.report.mkdir(parents=True)
    with tempfile.TemporaryDirectory() as temp:
        app = Path(temp) / "vm-publish"
        build(sysroot, app, args.arch, SOURCE)
        meta = dict(arch=args.arch, root=digest(root), probe=digest(app), source=digest(SOURCE))
        if single:
            meta.update(image=digest(args.image))
            launch(args.image, root, app, 4, args.report / "functional.log", args.arch, init="/vm-publish")
        else:
            meta.update(before=digest(args.before), after=digest(args.after))
            check(meta["before"] != meta["after"], "identical images")
            for n in (4, 8):
                for i, side in enumerate(ORDER):
                    image = getattr(args, side)
                    check(digest(image) == meta[side] and digest(root) == meta["root"], "changed inputs")
                    launch(image, root, app, n, args.report / f"{n}-{i}-{side}.log",
                           args.arch, init="/vm-publish")
    report = compare(args.report, meta)
    (args.report / "report.json").write_text(json.dumps(report, indent=2, sort_keys=True) + "\n")


if __name__ == "__main__":
    main()
