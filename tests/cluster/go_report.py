#!/usr/bin/env python3
"""Reconcile three live Go nodes, both boots and the four-architecture media."""
import argparse
import json
from pathlib import Path
import subprocess
import sys

sys.dont_write_bytecode = True
from evidence import ISAS, NODES, check_inputs, digest, replay, require

PHASES = ("fresh", "recovered")


def summarize(folders, checkout=None, root=None):
    images, logs, platforms = set(), set(), {}
    baseline, cpus, kernel = None, None, None
    for folder in folders:
        data = (folder / "membership.json").read_bytes()
        meta = json.loads(data)
        arch, count, build = meta["arch"], meta["cpus_per_vm"], meta["build"]
        require(arch in ISAS and arch not in platforms and meta["workload"] == "membership"
                and not meta["rxe"] and len(meta["boots"]) == 2 and set(meta["esp"]) == set(PHASES)
                and set(meta["go_smp"]) == set(PHASES), "incomplete or duplicated Go topology")
        require(type(count) is int and count >= 2 and (cpus is None or cpus == count),
                "mixed Go worker counts")
        cpus = count
        check_inputs(build)
        require(baseline is None or baseline == build, "different cluster programs")
        baseline = build
        phases = platforms[arch] = {}
        for i, phase in enumerate(PHASES):
            row = replay(folder, phase)
            require(row["profile"] == 0 and row["receipts"]["membership.json"] == digest(data),
                    "changed membership evidence")
            require(kernel is None or kernel == row["kernel"], "different kernels")
            kernel = row["kernel"]
            members = meta["boots"][i]
            require(set(meta["go_smp"][phase]) == set(NODES), "unexpected node records")
            require(len({(v["term"], v["version"]) for v in members.values()}) == 1,
                    "members did not converge")
            for node in NODES:
                raw = row["receipts"][f"{phase}-{node}.log"]
                require(raw not in logs, "repeated guest console")
                logs.add(raw)
                images.add(meta["esp"][phase][node])
                if i:
                    require(members[node]["version"] > meta["boots"][0][node]["version"],
                            "membership stopped advancing after reboot")
            phases[phase] = dict(leader=members["1"]["leader"], members=members,
                                 execution=meta["go_smp"][phase], reports=row["receipts"],
                                 image=meta["esp"][phase], qemu=row["qemu"])
    require(set(platforms) == set(ISAS) and len(images) == len(logs), "missing platform or reused ESP")
    result = dict(cpus_per_vm=cpus, build=baseline, kernel=kernel, boots=len(logs), platforms=platforms)
    # A separately checked checkout is not a substitute for a revision in
    # the launch manifest. Report each independently.
    if checkout is not None:
        def git(*args):
            return subprocess.check_output(["git", "-C", checkout, *args], text=True).strip()
        revision = git("rev-parse", "HEAD")
        git("diff", "--exit-code", "--quiet", "HEAD")
        require(baseline["revision"] in (None, revision)
                and digest((checkout / "glenda").read_bytes()) == baseline["launcher"],
                "launcher or checkout differs")
        result["verified_checkout"] = revision
    if root is not None:
        for arch, expected in baseline["init"].items():
            require(digest((root / arch / "init").read_bytes()) == expected, "changed guest executable")
        result["checked_executables"] = True
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folders", nargs="+", type=Path)
    parser.add_argument("--checkout", type=Path, help="clean tracked tree containing the launcher")
    parser.add_argument("--root", type=Path, help="compare all four init executables")
    args = parser.parse_args()
    print(json.dumps(summarize(args.folders, args.checkout, args.root), indent=2, sort_keys=True))
