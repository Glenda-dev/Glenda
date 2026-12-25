#!/usr/bin/env python3
"""Merge three distinct Git SSH runs, excluding any unexpected or sensitive fields."""
import argparse
import json
from pathlib import Path
import re
import sys

sys.dont_write_bytecode = True
from git_ssh import ARCHES, BLOB, IMAGE, require, sha256


def merge(folder, expected=IMAGE):
    require(re.fullmatch("[0-9a-f]{64}", expected), "invalid image digest")
    counts = dict(boots=2, auth_rejected=2, wrong_host_rejected=2, ssh_exit=[37, 37],
                  pushes=2, clones=2, fetches=1, git_fsck=4, volume_fsck=2, cleanup=True)
    result = dict(image=expected, binary_sha256=sha256(BLOB).hexdigest(), per_arch=counts, runs={})
    layers = set()
    for arch in ARCHES:
        row = json.loads((folder / f"{arch}.json").read_text())
        require(row["arch"] == arch and row["image"] == expected and row["binary_sha256"] == result["binary_sha256"]
                and all(type(row[k]) is type(v) and row[k] == v for k, v in counts.items()),
                "wrong product, checks or arch")
        require(len(row["layers"]) == 3 and all(re.fullmatch("[a-f0-9]{64}", value)
                for value in [row["source"], row["manifest"], row["index"], *row["layers"]]), "disk digests")
        layers.update(row["layers"])
        for field in ("first", "tip", "manifest"):
            require(result.setdefault(field, row[field]) == row[field], "inconsistent " + field)
        require(row["first"] != row["tip"] and all(re.fullmatch("[a-f0-9]{40}", row[k])
                for k in ("first", "tip")), "commit ids")
        require(set(row["packages"]) == {"git", "openssh-server"} and
                all(re.fullmatch(r"[0-9][0-9a-z_.+-]*-r[0-9]+", v) for v in row["packages"].values()),
                "package versions")
        result["runs"][arch] = {k: row[k] for k in ("packages", "index", "source", "layers")}
    require(len(layers) == 3 * len(ARCHES), "duplicate volume")
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folder", type=Path)
    parser.add_argument("--sha256", default=IMAGE)
    args = parser.parse_args()
    print(json.dumps(merge(args.folder, args.sha256), indent=2))
