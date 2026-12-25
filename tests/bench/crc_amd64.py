"""Recompute AMD64 CRC32C medians. No build, guest or network required."""
import argparse
import hashlib
import json
import re
from pathlib import Path
from statistics import median

DOC = Path(__file__).resolve().parents[2] / "docs/implementation"
CASES = dict(same="单目录", pair="两目录", rotate="三目录", evict="九目录淘汰",
             walk="128 目录", inode="inode", descriptor="块组描述符", bitmap="位图")
RUNS = ("host", "max", "max,-hypervisor,-sse4.2", "max,-hypervisor")
CPU = r"(?:Intel\(R\)|AMD) [a-zA-Z0-9 ().@+-]{1,90}"
VERSION = dict(go=r"go[0-9]+(?:\.[0-9]+){2}(?:-X:[a-z0-9,]+)?",
               rustc=r"[0-9]+(?:\.[0-9]+){2}(?:-nightly)? \([0-9a-f]{9,40} [0-9]{4}-[0-9]{2}-[0-9]{2}\)",
               lld=r"\d+\.\d+\.\d+", qemu=r"\d+\.\d+\.\d+")


def need(ok, reason):
    if not ok:
        raise ValueError(reason)


def cases(early):
    return [*CASES, "super"] if early else list(CASES)


def modes(early):
    return ["soft", "hard"] if early else ["software", "selected"]


class Log:
    def __init__(self, path):
        self.raw = path.read_bytes()
        self.lines = iter(self.raw.decode("ascii").splitlines())
        self.line = 0
        self.package = None

    def take(self, pattern):
        self.line += 1
        match = re.fullmatch(pattern, next(self.lines, ""))
        need(match, f"unexpected or missing record on line {self.line}")
        return match.groups()

    def finish(self):
        need(next(self.lines, None) is None, "trailing input")
        return hashlib.sha256(self.raw).hexdigest()

    def measurements(self, host, early=False):
        self.take("goos: linux")
        self.take("goarch: amd64")
        pkg, = self.take("pkg: (glenda/probe)" if early else r"pkg: (glenda/target/crc-amd64\.[a-zA-Z0-9]{8})")
        need(self.package in (None, pkg), "package changed")
        self.package = pkg
        cpu, = self.take(f"cpu: ({CPU})" if host else r"cpu: (QEMU TCG CPU version [0-9.]+\+)")
        root = "BenchmarkAB" if early else "BenchmarkSelection"
        if not early:
            self.take(root)
        samples = {}
        for mode in modes(early):
            prefix = root + "/" + mode
            if not early:
                self.take(prefix)
            samples[mode] = {}
            for k in cases(early):
                label = prefix + "/" + k
                if not early:
                    self.take(label)
                tail = r"\s+\d+\.\d+ MB/s\s+0 B/op\s+0 allocs/op" if k in list(CASES)[:5] else ""
                rows = []
                for _ in range(5):
                    n, ns = self.take(label + r"\s+([1-9]\d*)\s+(\d+(?:\.\d+)?) ns/op" + tail)
                    rows.append([int(n), float(ns)])
                samples[mode][k] = rows
        self.take("PASS")
        return dict(cpu=cpu, samples=samples)


def parse(path, tools, early=()):
    log = Log(path)
    runs = {}
    for i, name in enumerate(RUNS):
        flags = []
        for _ in range(5 if i < 2 else 1):
            for test in ("TestSelectedCRC", "TestLeafSnapshot"):
                log.take("=== RUN   " + test)
                if test == "TestSelectedCRC":
                    bit, = log.take(r"    check_test\.go:\d+: hardware=([01])")
                    flags.append(int(bit))
                log.take("--- PASS: " + test + r" \(\d+\.\d+s\)")
        runs[name] = log.measurements(i == 0) if i < 2 else {}
        if i >= 2:
            log.take("PASS")
        runs[name]["hardware"] = flags
    result = dict(format="crc-amd64-v1", tools=tools, columns=["iterations", "ns/op"],
                  sha256=log.finish(), runs=runs)
    if early:
        result["early"] = {}
        for name, source in zip(RUNS[:2], early):
            log = Log(source)
            item = log.measurements(name == "host", True)
            if name == "host":
                log.take(r"ok\s+glenda/probe\s+\d+\.\d+s")
            item["sha256"] = log.finish()
            result["early"][name] = item
    validate(result)
    return result


def keys(obj, expected):
    need(isinstance(obj, dict) and set(obj) == set(expected), "missing or unknown field")


def checksum(s):
    need(re.fullmatch("[0-9a-f]{64}", s), "invalid source digest")


def validate(data):
    early = "early" in data
    keys(data, ["format", "tools", "columns", "sha256", "runs"] + (["early"] if early else []))
    need(data["format"] == "crc-amd64-v1" and data["columns"] == ["iterations", "ns/op"], "schema")
    checksum(data["sha256"])
    keys(data["tools"], VERSION)
    for name, pattern in VERSION.items():
        need(re.fullmatch(pattern, data["tools"][name], re.ASCII), "invalid tool identifier")
    keys(data["runs"], RUNS)
    if early:
        keys(data["early"], RUNS[:2])
    for i, name in enumerate(RUNS):
        run = data["runs"][name]
        keys(run, ["hardware", "cpu", "samples"] if i < 2 else ["hardware"])
        flags = run["hardware"]
        need(isinstance(flags, list) and len(flags) == (5 if i < 2 else 1) and
             all(type(f) is int and f in (0, 1) for f in flags) and len(set(flags)) == 1
             and (i == 0 or flags[0] == int(i == 3)), "unexpected selection")
        if i >= 2:
            continue
        need(re.fullmatch(CPU if i == 0 else r"QEMU TCG CPU version [0-9.]+\+", run["cpu"]),
             "invalid CPU")
        for prior in ([False, True] if early else [False]):
            item = data["early" if prior else "runs"][name]
            if prior:
                keys(item, ["sha256", "cpu", "samples"])
                checksum(item["sha256"])
                need(item["cpu"] == run["cpu"], "changed CPU")
            keys(item["samples"], modes(prior))
            for group in item["samples"].values():
                keys(group, cases(prior))
                for rows in group.values():
                    need(isinstance(rows, list) and len(rows) == 5, "sample count")
                    for pair in rows:
                        need(isinstance(pair, list) and len(pair) == 2 and type(pair[0]) is int
                             and 0 < pair[0] < 2**63 and type(pair[1]) in (int, float)
                             and 0 < pair[1] < 2**63, "invalid sample")


def render(data, early=False):
    result = []
    for key in cases(early):
        line = [CASES.get(key, "1020 字节")]
        for name in RUNS[:2]:
            rows = data["early" if early else "runs"][name]["samples"]
            for mode in modes(early):
                line.append(f"{median(pair[1] for pair in rows[mode][key]):.12g}")
        result.append("| " + " | ".join(line) + " |")
    return "\n".join(result)


def unique(pairs):
    need(len(dict(pairs)) == len(pairs), "duplicate field")
    return dict(pairs)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--log", type=Path)
    parser.add_argument("--early", type=Path, nargs=2)
    parser.add_argument("--tools", nargs=4, metavar=("GO", "RUSTC", "LLD", "QEMU"))
    parser.add_argument("--data", type=Path, default=DOC / "crc-amd64.json")
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    if args.log:
        need(args.tools, "supply the producing tool versions")
        data = parse(args.log, dict(zip(VERSION, args.tools)), args.early)
        if not args.check:
            text = json.dumps(data, indent=2)
            print(re.sub(r'\[\s*\[\s*\d+[\d.\s,\[\]]*?\]\s*\]',
                         lambda m: json.dumps(json.loads(m[0])), text))
            return
    else:
        need(not args.tools and not args.early, "expected --log")
    saved = json.loads(args.data.read_text(), object_pairs_hook=unique)
    validate(saved)
    if args.log:
        need(saved == data, "log differs from retained results")
    if args.check:
        doc = (DOC / "crc-amd64.md").read_text()
        need(doc.count(hashlib.sha256(args.data.read_bytes()).hexdigest()) == 1, "artifact digest mismatch")
        need(saved["runs"]["host"]["hardware"] == [1] * 5 and "early" in saved, "reference coverage")
        for prior in (False, True):
            need(doc.count(render(saved, prior)) == 1, "median table differs")
        print("PASS 160 selected + 180 exploratory timings, two CPU controls")
    else:
        print(render(saved))
        if "early" in saved:
            print(render(saved, True))


if __name__ == "__main__":
    main()
