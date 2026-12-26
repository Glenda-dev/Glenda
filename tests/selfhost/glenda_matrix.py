#!/usr/bin/env python3
"""Replay three independently pinned Glenda evidence + sealed acceptance pairs.

Repeat --run MEDIA BUILDER_JSON BUILDER_SHA256 BATCH SEALED_SHA256 three times.
Use trusted pins saved separately after evidence.py and sealed.py finish.
The builder audit (including the stopped disk) must already have passed.
Only the media inspection and sealed Alpine audits are replayed here.
"""
import argparse
import json
from pathlib import Path
import sys

sys.dont_write_bytecode = True
TESTS = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(TESTS / "alpine"), str(TESTS / "boot")]
import sealed
from sealed import ARCHES, require


def verify(run):
    media, evidence, builder_pin, batch, sealed_pin = run
    batch = Path(batch)
    builder = sealed.pinned(Path(evidence), builder_pin)
    record = sealed.pinned(batch/"sealed-public.json", sealed_pin)
    source = sealed.inspect((media, evidence, builder_pin))
    require(sealed.review(batch, source, record["main_public_sha256"], replay=True) == record,
            "sealed replay differs")
    product = builder["product"]
    require(product["guest_verified_inputs"] is True, "missing guest inventory verification")
    shared = {key: source[key] for key in ("product_commit", "source_tree", "source_files")}
    shared.update({key: product[key] for key in
                   ("guest_script_sha256", "input_manifest_sha256", "input_files")})
    row = {key: record[key] for key in ("image", "manifest", "product_sha256",
           "builder_evidence_sha256", "main_public_sha256", "supplement_public_sha256")}
    row["sealed_sha256"] = sealed_pin
    row["reboots"] = {arch: product["reboots"][arch]["boot"] for arch in sorted(ARCHES)}
    return source["builder_arch"], shared, row, builder["attempts"]


def aggregate(runs):
    require(len(runs) == len(ARCHES), "expected three runs")
    rows, shared = {}, None
    images, bootstraps, transcripts, reports, batches = set(), set(), set(), set(), set()

    def unique(seen, value):
        require(value not in seen, "duplicate evidence across builders")
        seen.add(value)

    for run in runs:
        arch, common, row, attempts = verify(run)
        require(arch not in rows, "duplicate builder")
        require(shared is None or shared == common, "different product sources or inputs")
        shared = common
        for attempt in attempts:
            bootstraps.add(attempt["bootstrap"])
            unique(reports, attempt["report"])
            unique(transcripts, attempt["serial"])
        for serial in row["reboots"].values():
            unique(transcripts, serial)
        unique(images, row["image"])
        for key in ("main_public_sha256", "supplement_public_sha256"):
            unique(batches, row[key])
        rows[arch] = row
    require(set(rows) == ARCHES and not images & bootstraps, "missing builder or reused bootstrap")
    return dict(format="glenda-selfhost-matrix-1", status="pass", remote=sealed.REMOTE,
                **shared, builders=rows, product_reboots=sum(len(r["reboots"]) for r in rows.values()),
                main_boots=63*len(rows), supplement_boots=30*len(rows))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--run", nargs=5, action="append", required=True,
                        metavar=("MEDIA", "BUILDER_JSON", "BUILDER_SHA256", "BATCH", "SEALED_SHA256"))
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    try:
        result = aggregate(args.run)
        with args.output.open("x") as stream:
            print(json.dumps(result, indent=2, sort_keys=True), file=stream)
    except Exception as exc:
        parser.exit(1, f"matrix verification failed ({type(exc).__name__})\n")


if __name__ == "__main__":
    main()
