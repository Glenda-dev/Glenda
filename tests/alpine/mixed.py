#!/usr/bin/env python3
"""Replay live reports from a single mixed --disk run, without invoking QEMU."""
import argparse
import json
from pathlib import Path
import re
import subprocess
import sys

sys.dont_write_bytecode = True
import audit
from accept import BOOT_COUNT, SUPPORTED, TESTS, digest, evidence_digest, inspect, read
from audit import check, sha
from wire.authenticate import verify as verify_network

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "debian"))
from summary import reviewed as review_debian


def coverage(report, others, targets):
    arches = set(report["tests"])
    check(arches and others and not arches.intersection(others)
          and arches.union(others) == set(targets) <= set(SUPPORTED), "incomplete or repeated ISA")
    check(report["status"] == "pass" and report["live"] is True and report["physical"] == "not-run"
          and report["same_revision"] is True and report["revision"]["modified"] is False
          and re.fullmatch("[a-f0-9]{40}", report["revision"]["commit"])
          and report["boot_count"] == len(arches) * sum(BOOT_COUNT.values()), "incomplete live suite")
    for row in report["tests"].values():
        check(set(row) == set(TESTS) and all(value["status"] == "pass" for value in row.values()),
              "missing live case")


def replay(image, disk, reports):
    suites, debian = [], {}
    for filename, pin in reports:
        path = Path(filename)
        check(digest(path) == sha(pin), "different report")
        record = read(path)
        if path.name == "acceptance.json":
            suites.append((path.parent, record, pin))
        else:
            check(path.name == "report.json" and record["status"] == "pass"
                  and record["scope"] == "full" and record["live"] is True
                  and record["arch"] not in debian, "invalid Debian report")
            debian[record["arch"]] = (path.parent, pin)
    check(len(suites) == 1, "expected one Alpine suite")
    root, report, anchor = suites[0]
    coverage(report, set(debian), read(image / "slices.json"))
    product = inspect(image, sorted(report["tests"]))
    identity = product["image"], product["manifest"]
    check(product == read(root / "product.json") and product["platform"] == report["platform"]
          and identity == (report["image"], report["manifest"])
          and digest(root / "product.json") == sha(report["product_sha256"])
          and evidence_digest(root) == sha(report["evidence_sha256"]), "different product or evidence")
    results, serials = {}, set()
    for arch, cases in report["tests"].items():
        source = digest(disk / arch / "system.ext4")
        fixture = read(root / arch / "fixture.json")
        check(source == fixture["initial_sha256"], "different Alpine root")
        audit.architecture(root, arch, product, cases, serials)
        n2 = root / arch / "N2"
        verify_network(n2, read(n2 / "n2.json"), fixture["official_files"])
        results[arch] = dict(distribution="Alpine", source=source, report=anchor,
                             boots=sum(BOOT_COUNT.values()), cases=sorted(cases))
    check(len(serials) == report["boot_count"] == len(list(root.rglob("serial.log"))),
          "unexpected Alpine boot count")
    for arch, (folder, pin) in debian.items():
        source = (disk / arch / "system.ext4").resolve(strict=True)
        row = review_debian(arch, folder, pin, source, image, identity)
        phases = row["phases"]
        for phase in phases.values():
            serials.add(phase["serial_sha256"])
        results[arch] = dict(distribution="Debian", source=row["source_sha256"], report=pin,
                             boots=2, glibc=row["glibc"], checks=sum(len(p["passed"]) for p in phases.values()))
    check(len(serials) == report["boot_count"] + 2 * len(debian), "duplicate boot")
    check(all(digest(Path(path)) == pin for path, pin in reports), "report changed during verification")
    return dict(status="pass", live=True, boot_count=len(serials), commit=report["revision"]["commit"],
                image=product["image"], manifest=product["manifest"], results=results)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--disk", required=True, type=Path)
    parser.add_argument("--image", required=True, type=Path)
    parser.add_argument("--report", required=True, nargs=2, metavar=("FILE", "SHA256"), action="append")
    args = parser.parse_args()
    try:
        print(json.dumps(replay(args.image.resolve(), args.disk, args.report), indent=2, sort_keys=True))
    except (KeyError, ValueError, TypeError, OSError, RuntimeError, IndexError, subprocess.SubprocessError):
        parser.exit(1, "Mixed root evidence verification failed\n")
