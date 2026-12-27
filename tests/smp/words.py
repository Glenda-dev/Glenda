#!/usr/bin/env python3
"""Check registered private and shared waits in booted Linux processes."""
import argparse
import json
from pathlib import Path
import re
import shutil
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from run import (BASE, COUNTS, MACHINES, build, check, check_amd64_aps,  # noqa: E402
                 check_loongarch_aps, check_remote_calls, digest, launch)
from receipts import drain, records  # noqa: E402

HERE = Path(__file__).resolve().parent
APPS = {"words": HERE / "words.c", "shm": HERE.parent / "apps/shm.c"}
RUNS = (("words", "off"), ("words", "on"), ("shm", "on"))
MESSAGE = "SMP_WORD pairs=4 requeued=128 delivered=128 duplicates=0"
ROOT = HERE.parents[1]


def compiler_runtime(mirror, base, arch, work):
    # Static musl printf pulls in quad-float helpers even for integer formats.
    # Resolve the real target runtime from the authenticated Alpine package set.
    sys.path.insert(0, str(ROOT / "tools/selfhost"))
    from packages import native_apk, sources, verify

    apk = native_apk(base / "packages", work, work, True)
    archive, _ = sources(arch, work / "source", base / arch / "source")
    manifest = json.loads((mirror / arch / "manifest.json").read_text())
    check(manifest["arch"] == arch and manifest["mini_sha256"] == digest(archive),
          "wrong package set")
    row = manifest["packages"]["libgcc-static"]
    name = f'libgcc-static-{row["version"]}.apk'
    check(row["path"] == f"main/{arch}/{name}" and "/" not in name, "bad runtime package")
    package = work / name
    shutil.copyfile(mirror / row["path"], package)
    check(digest(package) == row["sha256"], "libgcc package changed")
    sp.run(["tar", "-xzf", archive, "-C", work, "./etc/apk/keys"], check=True)
    verify([*apk, "--root", work, "--arch", arch, "--no-network", "--no-cache",
            "--repositories-file", "/dev/null"], [package])
    sp.run(["tar", "--ignore-zeros", "--warning=no-unknown-keyword", "-xzf", package,
            "-C", work, "--no-same-owner", "--no-same-permissions", "usr/lib/gcc"], check=True)
    libraries = list(work.glob(f"usr/lib/gcc/{arch}-alpine-linux-musl/*/libgcc.a"))
    check(len(libraries) == 1, "missing or ambiguous runtime")
    return libraries


def suite(negative):
    if negative:
        return (dict(APPS, interest=HERE / "interest.c"),
                (*RUNS, ("interest", "off"), ("interest", "on")))
    return APPS, RUNS


def parse(path, arch, cpus, app, route, negative=False):
    lines = path.read_text(errors="replace").splitlines()
    if arch == "x86_64":
        check_amd64_aps(lines, cpus, path)
    if arch == "loongarch64":
        check_loongarch_aps(lines, cpus)
    check_remote_calls(lines, cpus, path)
    check(not any(re.search("panic|errno=|GLENDA:(FAIL|EXCEPTION|FATAL)", s, re.I)
                  for s in lines), "word test failure")
    exits = [s for s in lines if s.startswith("GLENDA:TRACE t=1 a=1003 ")]
    check(len(exits) == 1 and re.fullmatch(r"GLENDA:TRACE t=1 a=1003 b=0x1 c=0x0 d=0x[0-9a-f]+",
                                         exits[0]), "probe exit")
    passed = (["SMP_WORD empty=1024 moved=128 collision=128 delivered=128 duplicate=0"]
              if app == "interest" else [MESSAGE] if app == "words"
              else ["cancelled futex passed", "shared futex passed", "shm passed"])
    check([s for s in lines if s.startswith("SMP_WORD ") or s.endswith(" passed")] == passed,
          "incorrect probe results")
    order = [f"GLENDA:DISPATCH_SET cpus={cpus} first=0 offline=256", *passed, exits[0],
             f"GLENDA:CPU_RETIRED count={cpus}", "GLENDA:FLUSH status=0",
             "GLENDA:ENVIRONMENT_REAPED"]
    check(all(lines.count(s) == 1 for s in order) and sorted(order, key=lines.index) == order,
          "word test lifecycle")
    online = set(range(cpus))
    channels = drain(lines, online, 2, 4)
    wake = records(lines, "WAKE", "mode direct notified changed", online)
    work = records(lines, "WORK", "entries calls services dispatch timers", online)
    for i, item in wake.items():
        check(item["mode"] == (3 if route == "on" else 0)
              and max(item["direct"], item["notified"], item["changed"]) <= work[i]["services"],
              "invalid wake counters")
    direct = sum(w["direct"] for w in wake.values())
    notified = sum(w["notified"] for w in wake.values())
    if route == "off":
        check(direct == notified == 0, "wake bypass active")
    elif app in ("words", "interest"):
        check(direct >= 128 and notified > 0, "missing direct requeue completions")
    check(not any(v["discarded"] for v in channels), "leftover permits")
    interest = {}
    if negative:
        marks = records(lines, "INTEREST", "enabled empty possible", online)
        check(all(row["enabled"] == 1 and row["empty"] <= work[i]["calls"] and
                  row["possible"] <= work[i]["entries"] for i, row in marks.items()),
              "bad interest accounting")
        interest = {k: sum(v[k] for v in marks.values()) for k in ("empty", "possible")}
        if app == "interest":
            # Timers and kernel rescheduling can send a few operations
            # to policy. Semantic success is checked by the guest itself.
            check(interest["empty"] >= 512 and interest["possible"] >= 128,
                  "negative or occupied-bucket path not exercised")
    return dict(cpus=cpus, app=app, route=route, serial=digest(path), direct=direct, **interest,
                notified=notified, changed=sum(w["changed"] for w in wake.values()),
                received=sum(c["received"] for c in channels))


def replay(out):
    meta = json.loads((out / "inputs.json").read_text())
    counts, arch = meta["cpus"], meta["arch"]
    negative = meta.get("negative", False)
    check(type(negative) is bool, "invalid interest option")
    apps, cases = suite(negative)
    check(counts and len(counts) == len(set(counts)) and set(counts) <= set(COUNTS)
          and arch in MACHINES and meta["sources"] == {a: digest(p) for a, p in apps.items()}
          and meta["binaries"] == {a: digest(out / a) for a in apps}, "bad probe or topology")
    runs = [parse(out / f"{n}-{app}-{mode}.log", arch, n, app, mode, negative)
            for n in counts for app, mode in cases]
    check(len(list(out.glob("*.log"))) == len(runs), "unexpected log")
    return json.dumps(dict(inputs=meta, runs=runs), indent=2) + "\n"


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--arch", choices=MACHINES)
    p.add_argument("--image", type=Path)
    p.add_argument("--cpus", choices=COUNTS, nargs="+", type=int, default=[4])
    p.add_argument("--negative", action="store_true")
    p.add_argument("--min-memory-gib", type=int, default=6)
    p.add_argument("--root", type=Path, default=BASE)
    p.add_argument("--mirror", type=Path, default=ROOT / "target/selfhost-apk")
    mode = p.add_mutually_exclusive_group(required=True)
    mode.add_argument("--report", type=Path)
    mode.add_argument("--replay", type=Path)
    args = p.parse_args()
    if args.replay:
        data = replay(args.replay)
        check(data == (args.replay / "summary.json").read_text(), "modified word run")
        print(data, end="")
        return
    if not (args.arch and args.image and args.image.is_file()):
        p.error("specify --arch and --image")
    apps, cases = suite(args.negative)
    out = args.report
    out.mkdir(parents=True)
    root = args.root / args.arch
    disk = root / "base.ext4"
    with tempfile.TemporaryDirectory() as td:
        runtime = ([] if args.arch == "x86_64" else compiler_runtime(
            args.mirror, args.root, args.arch, Path(td)))
        for app, source in apps.items():
            build(root / "probe-sysroot", out / app, args.arch, source,
                  runtime=runtime if app == "shm" else ())
        libs = [digest(lib) for lib in runtime]
    meta = dict(arch=args.arch, cpus=args.cpus, image=digest(args.image), disk=digest(disk),
                compiler_runtime=libs,
                sources={a: digest(s) for a, s in apps.items()},
                binaries={a: digest(out / a) for a in apps})
    if args.negative:
        meta["negative"] = True
    (out / "inputs.json").write_text(json.dumps(meta, indent=2) + "\n")
    for n in args.cpus:
        for app, mode in cases:
            while args.min_memory_gib and int(re.search(
                    r"MemAvailable:\s+(\d+)", Path("/proc/meminfo").read_text())[1]
            ) <= args.min_memory_gib << 20:
                time.sleep(5)
            log = out / f"{n}-{app}-{mode}.log"
            opts = ("glenda.smp.wake=" + mode,)
            if args.negative:
                opts += ("glenda.smp.negative=on",)
            launch(args.image, disk, out / app, n, log, args.arch,
                   init="/" + app, extra=opts)
            print(parse(log, args.arch, n, app, mode, args.negative), flush=True)
    check(meta["image"] == digest(args.image) and meta["disk"] == digest(disk), "media changed")
    (out / "summary.json").write_text(replay(out))


if __name__ == "__main__":
    main()
