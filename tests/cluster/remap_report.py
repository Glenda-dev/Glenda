#!/usr/bin/env python3
"""Join the same-VA replacement journals with boot and transport evidence."""
import argparse
from itertools import product
import json
from pathlib import Path

import evidence
from evidence import require
import libc_move


def check_mapping(mapping, source):
    require((mapping["allocations"], mapping["removals"], mapping["last_sequence"],
             mapping["live_bytes"], mapping["live_extents"], mapping["peak_bytes"]) ==
            (4, 1, 6, 12288, 3, 12288), "unexpected mapping population")
    addrs = mapping["addresses"]
    require(len(addrs) == 5 and addrs[1] == addrs[3] == addrs[4] and
            addrs[0] + 4096 == addrs[1] == addrs[2] - 4096, "missing middle-page reuse")
    require(len(mapping.get("replacements", [])) == 1, "one replacement required")
    proof = mapping["replacements"][0]
    # TID 4 owns the first split. TID 3 issues the mapping calls. The old
    # operation is the second growth entry in the original split session.
    serial = (1 << 58) + 2048 * 4 + 1024 + 2
    require(proof["op"] == [source, serial] and proof["methods"] == [60, 61] and
            (proof["old"], proof["new"]) == (3, 6), "wrong operation for delayed reply")
    old, new = proof["offsets"]
    require(new == old + 8192, "a replacement must use fresh backing past the third page")


def replay(folder):
    info = evidence.replay(folder, evacuated=True)
    raw = libc_move.audit(folder, maps=True)
    fabric = info["fabric"]
    require((raw["manager"], raw["target"]) == tuple(info["boots"][:2]) and
            raw["kernel"] == info["kernel"] and raw["app"] == fabric["app"] and
            raw["arch"] == info["arch"], "wrong movement or backing identity")
    require(all(raw["sha256"][k] == v for k, v in info["receipts"].items()
                if not k.startswith("rxe-")), "serials changed during replay")
    check_mapping(raw["mapping"], info["boots"][0])
    binaries = raw["run"]["binaries"]
    require(set(binaries) == set(evidence.ISAS) and len(set(binaries.values())) == 4 and
            all(map(evidence.valid_id, binaries.values())), "invalid client binaries")
    combined = dict(info["receipts"], **raw["sha256"])
    return dict(arch=info["arch"], profile=info["profile"], boots=info["boots"], qemu=info["qemu"],
                kernel=info["kernel"], app=raw["app"], build=raw["build"], binaries=binaries,
                plan=raw["plan"], control=raw["control"], mapping=raw["mapping"], source_stopped=True,
                fabric=dict(linux=fabric["linux"], initrd=fabric["initrd"],
                            cq={n: v["cq"] for n, v in fabric["totals"].items()}),
                inputs=evidence.digest(json.dumps(combined, sort_keys=True).encode()))


def matrix(rows):
    expected = set(product(evidence.ISAS, (0, 1)))
    require(len(rows) == len(expected) and {(r["arch"], r["profile"]) for r in rows} == expected,
            "four ISAs and both transport profiles required")
    for key in ("kernel", "binaries", "build"):
        require(all(r[key] == rows[0][key] for r in rows), f"different {key}")
    # The image layout belongs to an ISA. The independent application
    # grants and the test receipts belong to individual launches.
    require(len({(r["arch"], r["plan"]) for r in rows}) == len(evidence.ISAS)
            and len({r["plan"] for r in rows}) == len(evidence.ISAS),
            "different layout across transports or repeated layout across ISAs")
    for key in ("app", "inputs"):
        require(len({r[key] for r in rows}) == len(rows), f"repeated {key}")


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("folders", nargs="+", type=Path)
    cli.add_argument("--matrix", action="store_true")
    args = cli.parse_args()
    reports = [replay(path) for path in sorted(args.folders)]
    if args.matrix:
        matrix(reports)
    print(json.dumps(reports, indent=2))
