#!/usr/bin/env python3
"""Recompute the Go policy tables from launch manifests and original consoles."""
import argparse
import hashlib
import json
from pathlib import Path
import subprocess as sp
import sys

sys.dont_write_bytecode = True
import bench
import bench_queue
import reap
import service
from smp import check, sha


def read(tool, folder):
    text = tool.replay(folder)
    check(text == (folder / "summary.json").read_text(), "changed run table")
    data = json.loads(text)
    logs = {r["name"]: r["sha256"] for r in data["runs"]}
    check(len(logs) == len(data["runs"]) == len(set(logs.values())), "duplicated trial")
    check(set(logs) == {p.name for p in folder.glob("*.log")}, "extra or missing consoles")
    return data, dict(inputs=data["inputs"], boots=len(logs), digest=sha(folder / "summary.json"))


def same_platform(left, right, changes):
    def signature(meta):
        fixed = {k: v for k, v in meta.items() if k not in changes}
        fixed["arches"] = sorted(fixed["arches"])
        return fixed
    check(signature(left) == signature(right), "different firmware, probe or work schedule")


def table(tool, folder):
    data, summary = read(tool, folder)
    summary["rows"] = [{k: v for k, v in c.items() if k != "by_cpu"}
                       for c in data["comparisons"]]
    return summary


def queues(gate, local):
    groups = [table(bench_queue, folder) for folder in (gate, local)]
    same_platform(*(g["inputs"] for g in groups), {"clock"})
    check([g["inputs"]["clock"] for g in groups] == ["gate", "local"]
          and all("resume" not in g["inputs"] for g in groups), "unexpected clock comparison")
    return groups


def media(folder):
    common, files = reap.identity(folder)
    root = folder / "root.cpio"
    names = sp.check_output(["bsdtar", "-tf", root], text=True).splitlines()
    check(sorted(names) == ["etc/glenda/runtime", "etc/glenda/services", "init"],
          "unexpected Go root contents")
    manifest = {}
    for name in names:
        blob = sp.check_output(["bsdtar", "-xOf", root, name])
        if name == "init":
            files["program"] = hashlib.sha256(blob).hexdigest()
        else:
            manifest[name] = blob.decode("ascii")
    files["root"] = common["content"]["product"].pop("rootfs")
    common.update(manifest=manifest, unix_files=files.pop("service"))
    return common, files


def park(standard, registered, before, after):
    common, old = media(before)
    other, new = media(after)
    check(common == other and all(new[k] != old[k] for k in old),
          "park trials need identical kernels, loaders, manifests and services with different init")
    groups = []
    for folder, identity in ((standard, old), (registered, new)):
        data, summary = read(bench, folder)
        check(identity["image"] == summary["inputs"]["image"], "wrong Go image")
        summary.update(media=identity, rows=data["scaling"])
        groups.append(summary)
    same_platform(*(g["inputs"] for g in groups), {"image"})
    keys = ("arch", "cpus", "clock", "phase")

    def index(group):
        return {tuple(row[k] for k in keys): row for row in group["rows"]}

    base, change = map(index, groups)
    check(base.keys() == change.keys(), "different benchmark groups")
    for key, row in change.items():
        row["vs_standard"] = round(base[key]["median_ns"] / row["median_ns"], 5)
    return dict(kernel=common["content"]["sha256"], standard=groups[0], registered=groups[1])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_mutually_exclusive_group(required=True)
    modes.add_argument("--queues", nargs=2, type=Path, metavar=("GATE", "LOCAL"))
    modes.add_argument("--resume", type=Path)
    modes.add_argument("--service", type=Path)
    modes.add_argument("--park", nargs=4, type=Path, metavar=("STANDARD", "REGISTERED", "BEFORE", "AFTER"))
    args = parser.parse_args()
    if args.queues:
        result = queues(*args.queues)
    elif args.resume:
        result = table(bench_queue, args.resume)
        check(set(result["inputs"].get("resume", [])) == {"off", "local"}, "missing paired runs")
    elif args.service:
        result = table(service, args.service)
    else:
        result = park(*args.park)
    print(json.dumps(result, sort_keys=True, indent=2))
