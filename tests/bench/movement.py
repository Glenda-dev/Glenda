#!/usr/bin/env python3
"""Measure paired Portal migration service runs and independently replay their raw samples."""
import argparse
from collections import defaultdict
from hashlib import sha256
from itertools import product
import json
from math import ceil
import os
from pathlib import Path
import platform
import re
import subprocess
import tempfile

from paired import output

PACKAGE = Path("services/management/control/migration")
CASES = tuple(product(("first", "reuse", "private"), (1, 100000), (0, 1)))
VALUES = ("TotalNS", "StopToReleaseNS", "LastLookupNS", "Commands", "CommandBytes")
FIELDS = {"Round", "Mode", "Handles", "Waits", "Copied", "Maps", "RecordBytes", *VALUES}


def build(folder, ref, variant, fix=None):
    revision = output("git", "rev-parse", "--verify", f"{ref}^{{commit}}")
    binary = folder / variant
    with tempfile.TemporaryDirectory(dir=folder) as tmp:
        with subprocess.Popen(["git", "archive", revision], stdout=subprocess.PIPE) as source:
            subprocess.run(["tar", "-xf", "-", "-C", tmp], stdin=source.stdout, check=True)
            if source.wait():
                raise RuntimeError("incomplete source archive")
        if fix:
            patch = subprocess.check_output(["git", "diff", f"{fix}^", fix, "--", str(PACKAGE)])
            subprocess.run(["git", "apply", "--whitespace=error", "-"], cwd=tmp, input=patch, check=True)
        digest = sha256()
        for name in ("move_test.go", "scale_test.go"):
            digest.update((Path(tmp) / PACKAGE / name).read_bytes())
        subprocess.run(["go", "test", "-trimpath", "-c", "-o", binary, "./" + str(PACKAGE)], cwd=tmp, check=True)
    return dict(revision=revision, applied_fix=fix, fixture=digest.hexdigest(), executable=sha256(binary.read_bytes()).hexdigest())


def execute(folder, args):
    if args.pairs < 2 or args.pairs % 2 or args.rounds < 1 or args.rounds > 10000:
        raise ValueError("use an even number of pairs and 1..10000 rounds per run")
    folder.mkdir(mode=0o700, parents=True)
    fix = None
    if args.common_fix:
        fix = output("git", "rev-parse", "--verify", f"{args.common_fix}^{{commit}}")
        subprocess.run(["git", "merge-base", "--is-ancestor", fix, args.head], check=True)
    inputs = dict(old=build(folder, args.base, "old", fix), new=build(folder, args.head, "new"))
    if inputs["old"]["fixture"] != inputs["new"]["fixture"]:
        raise ValueError("both revisions must use the same measurement fixture")
    cpus = sorted(os.sched_getaffinity(0))
    if len(cpus) < 4:
        raise ValueError("select at least four allowed logical CPUs")
    cpus = list(map(int, args.cpus.split(","))) if args.cpus else cpus[:4]
    if len(cpus) != 4 or len(set(cpus) & os.sched_getaffinity(0)) != 4:
        raise ValueError("select four distinct allowed logical CPUs")
    meta = dict(pairs=args.pairs, rounds=args.rounds, cpus=cpus, platform=platform.platform(),
                go=output("go", "version"), inputs=inputs)
    (folder / "inputs.json").write_text(json.dumps(meta, indent=2) + "\n")
    for pair in range(args.pairs):
        for variant in (("old", "new") if pair % 2 == 0 else ("new", "old")):
            name = f"{pair}-{variant}"
            env = dict(os.environ, GOMAXPROCS="4", GLENDA_MOVE_SAMPLES=str(folder / (name + ".ndjson")),
                       GLENDA_MOVE_ROUNDS=str(args.rounds))
            with (folder / (name + ".log")).open("xb") as log:
                subprocess.run(["taskset", "-c", ",".join(map(str, cpus)), folder / variant,
                                "-test.run=^TestMeasuredMovement$", "-test.count=1", "-test.timeout=90m"],
                               env=env, stdout=log, stderr=subprocess.STDOUT, check=True)


def quantiles(values):
    rows = sorted(values)
    return {f"p{p}": rows[ceil(len(rows)*p/100)-1] for p in (50, 99)}


def read_samples(raw, rounds):
    samples = defaultdict(list)
    for line in raw.splitlines():
        r = json.loads(line)
        if not isinstance(r, dict) or set(r) != FIELDS:
            raise ValueError("unexpected measurement fields")
        kind, count, waits = key = (r["Mode"], r["Handles"], r["Waits"])
        if key not in CASES or r["Round"] != len(samples[key]) or any(
                type(v) is not int or v < 0 for k, v in r.items() if k != "Mode"):
            raise ValueError("invalid or repeated measurement")
        maps, copied, size = {"first": (3, 0, 1464), "reuse": (0, 0, 1056),
                              "private": (3, 19136512, 19146184)}[kind]
        if (r["Copied"], r["Maps"], r["RecordBytes"]) != (copied, maps, size):
            raise ValueError("record extent or mapping mismatch")
        if not (0 < r["StopToReleaseNS"] <= r["TotalNS"] and r["Commands"] >= 6 + 2 * maps
                and 96 * r["Commands"] <= r["CommandBytes"] <= 180 * r["Commands"]):
            raise ValueError("invalid measurement counters")
        samples[key].append(r)
    if any(len(samples[key]) != rounds for key in CASES):
        raise ValueError("missing movement observations")
    return samples


def replay(folder):
    meta = json.loads((folder / "inputs.json").read_bytes())
    old, new = [meta["inputs"][v] for v in ("old", "new")]
    if (old["fixture"] != new["fixture"] or type(meta["pairs"]) is not int
            or meta["pairs"] < 2 or meta["pairs"] % 2 or type(meta["rounds"]) is not int
            or not 1 <= meta["rounds"] <= 10000 or len(meta["cpus"]) != 4
            or len(set(meta["cpus"])) != 4 or any(type(n) is not int or n < 0 for n in meta["cpus"])):
        raise ValueError("unpaired measurements")
    if (new.get("applied_fix") is not None or
            old.get("applied_fix") is not None and not re.fullmatch("[0-9a-f]{40}", old["applied_fix"])):
        raise ValueError("invalid comparison patch")
    result = dict(**meta, samples_per_case=meta["rounds"]*meta["pairs"], receipts={}, rows=[])
    medians = defaultdict(list)
    for variant in ("old", "new"):
        version = meta["inputs"][variant]
        if (not re.fullmatch("[0-9a-f]{40}", version["revision"])
                or not re.fullmatch("[0-9a-f]{64}", version["fixture"])
                or sha256((folder / variant).read_bytes()).hexdigest() != version["executable"]):
            raise ValueError("changed benchmark executable or invalid source identity")
        rows = defaultdict(list)
        for pair in range(meta["pairs"]):
            name = f"{pair}-{variant}"
            raw = (folder / (name + ".ndjson")).read_bytes()
            if (folder / (name + ".log")).read_text().splitlines()[-1:] != ["PASS"]:
                raise ValueError("incomplete run")
            result["receipts"][name] = sha256(raw).hexdigest()
            for key, samples in read_samples(raw, meta["rounds"]).items():
                rows[key].extend(samples)
                medians[variant, key].append(quantiles(r["StopToReleaseNS"] for r in samples)["p50"])
        for mode, handles, waits in CASES:
            trials = rows[mode, handles, waits]
            first = trials[0]
            result["rows"].append(dict(variant=variant, mode=mode, handles=handles, waits=waits,
                copied=first["Copied"], maps=first["Maps"], records=first["RecordBytes"],
                **{k: quantiles(t[k] for t in trials) for k in VALUES}))
    result["paired_stop_to_release"] = []
    for key in CASES:
        before, after = medians["old", key], medians["new", key]
        mode, handles, waits = key
        result["paired_stop_to_release"].append(dict(mode=mode, handles=handles, waits=waits,
            old_p50_ns=before, new_p50_ns=after,
            faster=sum(y < x for x, y in zip(before, after, strict=True))))
    return result


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("folder", type=Path)
    cli.add_argument("--base", help="benchmark the two specified commits in a new output directory")
    cli.add_argument("--head", default="HEAD")
    cli.add_argument("--common-fix", help="apply the specified head-side correctness fix to the base migration package")
    cli.add_argument("--cpus", help="four allowed logical CPU IDs, comma separated")
    cli.add_argument("--pairs", default=8, type=int)
    cli.add_argument("--rounds", default=16, type=int)
    opts = cli.parse_args()
    out = opts.folder.resolve()
    if opts.base:
        execute(out, opts)
    print(json.dumps(replay(out), indent=2))
