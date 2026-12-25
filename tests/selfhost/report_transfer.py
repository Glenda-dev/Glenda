#!/usr/bin/env python3
"""Validate the retained transfer measurements and render all paired changes."""
import hashlib
import json
from pathlib import Path
import re
from statistics import median
import sys

CASES = [f"{group}-{op}" for group in ("none", "local", "other")
         for op in ("pread", "read", "preadv")] + ["other-pwrite"]
ARCHES = ("aarch64", "riscv64", "x86_64")
ORDER = "ABBAADDAADDA"


def check(condition):
    if not condition:
        raise ValueError("invalid transfer evidence")


def sha(value):
    check(isinstance(value, str) and re.fullmatch("[0-9a-f]{64}", value))


def render(data):
    check(data["cases"] == CASES and data["operations"] == 128)
    check(set(data["arches"]) == set(ARCHES))
    images = data["images"]
    check(set(images) == set("ABD"))
    for image in images.values():
        check(set(image) == {"glenda.img", "kernel.fatelf", "boot.index", "bindings.json",
                             "m0000009.fat"})
        for value in image.values():
            sha(value)
    for name in ("kernel.fatelf", "bindings.json", "glenda.img", "m0000009.fat"):
        count = 1 if name in ("kernel.fatelf", "bindings.json") else 3
        check(len({image[name] for image in images.values()}) == count)
    seen = set()
    lines = [
        "| 架构 | 场景 | AB | BA | AD 1 | DA 1 | AD 2 | DA 2 | D 中位数 |",
        "|---|---|---:|---:|---:|---:|---:|---:|---:|",
    ]
    for arch in ARCHES:
        record = data["arches"][arch]
        sha(record["base"])
        sha(record["probe"])
        rows = record["boots"]
        check(len(rows) == len(ORDER))
        for boot, label in zip(rows, ORDER):
            sha(boot["fsck"])
            sha(boot["serial"])
            check(boot["version"] == label and boot["serial"] not in seen)
            seen.add(boot["serial"])
            check(len(boot["total_ns"]) == len(CASES))
            for samples in boot["total_ns"]:
                check(len(samples) == 5 and all(type(x) is int and x > 0 for x in samples))
        for k, name in enumerate(CASES):
            values = [median(row["total_ns"][k])/128 for row in rows]
            changes = [100*(values[candidate]/values[base]-1)
                       for candidate, base in ((1,0),(2,3),(5,4),(6,7),(9,8),(10,11))]
            changes.append(median(changes[2:]))
            cells = [arch, name] + [f"{v:+.2f}" for v in changes]
            lines.append("| " + " | ".join(cells) + " |")
    return "\n".join(lines)


if __name__ == "__main__":
    directory = Path(__file__).resolve().parents[2]/"docs/implementation"
    source = directory/"transfer-results.json"
    table = render(json.loads(source.read_bytes()))
    if sys.argv[1:] == ["--check"]:
        check(table in (directory/"transfer-bench.md").read_text())
        print("PASS 36 boots, 1800 batches,", hashlib.sha256(source.read_bytes()).hexdigest())
    else:
        check(not sys.argv[1:])
        print(table)
