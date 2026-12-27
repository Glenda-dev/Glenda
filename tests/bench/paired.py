#!/usr/bin/env python3
"""Build, run and replay alternating pairs of Go service benchmarks."""

import argparse
from dataclasses import dataclass
import hashlib
import json
from pathlib import Path
import re
import statistics
import subprocess


@dataclass(frozen=True)
class Comparison:
    package: Path
    source: str
    fixture: str
    prefix: str
    bench: str
    names: tuple[str, ...]
    revision: str
    omit: tuple[str, ...] = ()


ROW = re.compile(r"(\S+)\s+(\d+)\s+([0-9.]+) ns/op\s+(\d+) B/op\s+(\d+) allocs/op")


def output(*argv):
    return subprocess.check_output(argv, text=True).strip()


def execute(case, folder, base, cpu, pairs):
    folder.mkdir(mode=0o700, parents=True)
    old = folder / "prior.go"
    old.write_bytes(subprocess.check_output(["git", "show", f"{base}:{case.package}/{case.source}"]))
    replacements = {str((case.package / case.source).resolve()): str(old)}
    replacements.update({str((case.package / name).resolve()): "" for name in case.omit})
    (folder / "overlay.json").write_text(json.dumps({"Replace": replacements}))
    (folder / case.fixture).write_bytes((case.package / case.fixture).read_bytes())
    for variant in ("old", "new"):
        overlay = ["-overlay=" + str(folder / "overlay.json")] if variant == "old" else []
        subprocess.run(["go", "test", "-c", *overlay, "-o", folder / variant,
                        "./" + str(case.package)], check=True)
    for pair in range(1, pairs + 1):
        for variant in (("old", "new") if pair % 2 else ("new", "old")):
            with (folder / f"{variant}-{pair}.log").open("xb") as log:
                subprocess.run(["taskset", "--cpu-list", str(cpu), folder / variant,
                                "-test.run", "^$", "-test.cpu", "1", "-test.bench", case.bench,
                                "-test.benchtime=300ms"], stdout=log, check=True)


def parse(case, path):
    lines = path.read_text().splitlines()
    if (len(lines) != 5 + len(case.names) or lines[2] != "pkg: glenda/" + str(case.package)
            or not lines[3].startswith("cpu: ") or lines[-1] != "PASS"):
        raise ValueError(f"incomplete benchmark in {path}")
    rows = {}
    for name, line in zip(case.names, lines[4:-1], strict=True):
        m = ROW.fullmatch(line)
        if not m or m[1] != case.prefix + name or int(m[2]) <= 0 or float(m[3]) <= 0:
            raise ValueError(f"unexpected benchmark in {path}: {line}")
        rows[name] = [int(m[2]), float(m[3]), int(m[4]), int(m[5])]
    return lines[:4], rows


def summarize(case, folder, pairs):
    header = None
    result = {name: {} for name in case.names}
    for variant in ("old", "new"):
        logs = [folder / f"{variant}-{p}.log" for p in range(1, pairs + 1)]
        if set(logs) != set(folder.glob(f"{variant}-*.log")):
            raise ValueError("unexpected number of paired runs")
        series = []
        for log in logs:
            platform, rows = parse(case, log)
            if header is not None and header != platform:
                raise ValueError("mixed benchmark platforms")
            header = platform
            series.append(rows)
        for name, values in result.items():
            samples = [rows[name] for rows in series]
            values[variant] = {
                "samples": samples,
                "median": [statistics.median(s[i] for s in samples) for i in (1, 2, 3)],
            }
    return {"platform": header, "columns": ["iterations", "ns/op", "B/op", "allocs/op"],
            "median_columns": ["ns/op", "B/op", "allocs/op"], "benchmarks": result}


def main(case, description):
    parser = argparse.ArgumentParser(description=description)
    parser.add_argument("directory", type=Path, help="fresh private log directory")
    parser.add_argument("--base", default=case.revision)
    parser.add_argument("--cpu", type=int, required=True)
    parser.add_argument("--pairs", type=int, default=12)
    parser.add_argument("--replay", action="store_true", help="summarize existing logs with the original build tree")
    args = parser.parse_args()
    if args.pairs < 2 or args.pairs % 2 or args.cpu < 0:
        parser.error("use an even number of pairs and a nonnegative CPU number")
    folder = args.directory.resolve()
    base = output("git", "rev-parse", "--verify", args.base + "^{commit}")
    if not args.replay:
        execute(case, folder, base, args.cpu, args.pairs)
    if ((folder / "prior.go").read_bytes() != subprocess.check_output(
            ["git", "show", f"{base}:{case.package}/{case.source}"])
            or (folder / case.fixture).read_bytes() != (case.package / case.fixture).read_bytes()):
        raise ValueError("changed reference or fixture")
    versions = {output("go", "version", folder / v).split(": ", 1)[1] for v in ("old", "new")}
    if len(versions) != 1:
        raise ValueError("mixed Go versions")
    result = summarize(case, folder, args.pairs)
    result.update(base=base, go=versions.pop(), cpu=args.cpu, pairs=args.pairs,
                  bench_time="300ms", order="AB BA",
                  source_sha256={name: hashlib.sha256((case.package / name).read_bytes()).hexdigest()
                                 for name in (case.source, case.fixture)})
    print(json.dumps(result, separators=(",", ":")))
