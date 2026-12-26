#!/usr/bin/env python3
"""Recheck an isolated kernel or service comparison without claiming Alpine acceptance."""
import argparse
import json
from pathlib import Path

from report import checked_file, compare, digest, replay_arch, require, unique_object
from console import TARGET


def replay(directory, before, after, roots, offsets=False, fragmented=False):
    base = directory.resolve(strict=True)
    source = checked_file(base, base/"comparison.json")
    record = json.loads(source.read_bytes(), object_pairs_hook=unique_object)
    count = record["repetitions"]
    expected = {"before": digest(before/"glenda.img"), "after": digest(after/"glenda.img")}
    require(type(count) is int and count > 0 and expected["before"] != expected["after"],
            "expected a pair of distinct images")
    require(set(record["arches"]) in (set(compare.ARCHES), set(compare.SUPPORTED)), "wrong ISA set")
    result = {}
    for arch, tests in sorted(record["arches"].items()):
        source_hash = digest(roots/arch/"system.ext4")
        pair, result[arch] = replay_arch(base, arch, count, tests, {"root":source_hash}, offsets, fragmented)
        require(pair == expected, "wrong image pair")
    return dict(scope="isolated performance comparison", images=expected,
                repetitions=count, comparison_sha256=digest(source), arches=result)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--before", type=Path, required=True)
    parser.add_argument("--after", type=Path, required=True)
    parser.add_argument("--roots", type=Path, default=TARGET/"alpine")
    compare.guest.suite_options(parser)
    print(json.dumps(replay(**vars(parser.parse_args())), indent=2, allow_nan=False))
