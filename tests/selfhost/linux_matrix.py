#!/usr/bin/env python3
"""Bind three or four independent Linux direct boots to trusted stopped-guest audits.

Repeat --run LINUX_DIR EVIDENCE_JSON EVIDENCE_SHA256 once per builder.
Use evidence.py --disk summaries and pins retained independently. "check"
only inspects products. "boot" creates a fresh private --batch directory.
Publish only linux-public.json and retain its SHA-256 for offline "replay".
Replay uses nm and the retained GDB transcripts, without starting QEMU.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tests/selfhost"))
import linux_entry as entry
import linux
from linux_product import GUEST_ARCH, artifacts, check, checksums

REMOTE = "https://github.com/Glenda-dev/Glenda.git"


def sha(raw):
    return hashlib.sha256(raw).hexdigest()


def pinned(path, anchor):
    raw = path.read_bytes()
    check(sha(raw) == anchor, "untrusted summary")
    return json.loads(raw)


def product_digest(record):
    # rebuild.py uses accept.write, with insertion order and a final newline.
    return sha((json.dumps(record, indent=2, ensure_ascii=False) + "\n").encode())


def prepare(runs, *, four_builders=False):
    expected = set(GUEST_ARCH) if four_builders else {"x86_64", "aarch64", "riscv64"}
    check(len(runs) == len(expected), "wrong builder count")
    common = None
    products = {}
    reports, serials = set(), set()
    for directory, path, pin in runs:
        root = Path(directory).resolve(strict=True)
        summary = pinned(Path(path), pin)
        check(summary.get("format") == "glenda-builder-evidence-2" and "origin" not in summary
              and summary["remote"] == REMOTE
              and summary["stopped_volume_rechecked"] is True, "unverified builder")
        attempts = summary["attempts"]
        check(isinstance(attempts, list) and attempts, "empty history")
        last = attempts[-1]
        guest = last["arch"]
        check(guest in expected and guest not in products, "invalid or repeated builder")
        arch = GUEST_ARCH[guest]
        identity = dict(commit=last["commit"], source_tree=summary["source_tree"],
                        source_files=summary["source_files"])
        check(all(re.fullmatch("[0-9a-f]{40}", identity[k]) for k in ("commit", "source_tree"))
              and type(identity["source_files"]) is int and identity["source_files"] > 0
              and common in (None, identity), "different source trees")
        common = identity
        pending = None
        for i, row in enumerate(attempts):
            check(row["workload"] == "linux" and row["arch"] == guest
                  and row["commit"] == identity["commit"] and type(row["build_exit"]) is int
                  and (row["build_exit"] == 0) == (i == len(attempts)-1)
                  and row["report"] not in reports and row["serial"] not in serials,
                  "inconsistent compile history")
            for key in ("report", "serial", "log", "git_log", "bootstrap", "before_fsck"):
                check(re.fullmatch("[0-9a-f]{64}", row[key]), "invalid build digest")
            # Mirror evidence.history/recovery_link. A clean SSH failure can
            # also exit 255, so only a confirmed killed VM requires recovery.
            if pending is None:
                check("recovered_from" not in row, "unexpected recovery claim")
            else:
                check(row.get("recovered_from") == pending, "wrong interrupted build report")
                pending = None
            if "interrupted" in row:
                check(row["interrupted"] is True and row["build_exit"] == 255
                      and type(row.get("returncode")) is int and row["returncode"] == -9
                      and "after_fsck" not in row and isinstance(row.get("stopped_fsck"), str)
                      and re.fullmatch("[0-9a-f]{64}", row["stopped_fsck"]),
                      "invalid interrupted builder")
                pending = row["report"]
            else:
                check("returncode" not in row and "stopped_fsck" not in row,
                      "unexpected interruption evidence")
            reports.add(row["report"])
            serials.add(row["serial"])
        check(re.fullmatch("[0-9a-f]{64}", last["after_fsck"]), "missing final filesystem check")
        product = summary["product"]
        # evidence.py sorts JSON keys. Restore the guest's sha256sum argument order.
        sums = {name: product["sha256"][name] for name in artifacts(arch)}
        anchor = sha(checksums(dict(sha256=sums)))
        record = entry.inputs(root, anchor, arch)
        original = dict(record, source=linux.ARCHIVE, source_sha256=linux.SHA256, log=last["log"])
        check(product == dict(version="6.12", **original)
              and product_digest(original) == summary["product_sha256"]
              and (root/".source-sha256").read_bytes() == (linux.SHA256+"\n").encode(),
              "different guest product")
        products[guest] = (root, arch, anchor, dict(builder_sha256=pin,
                           product_sha256=summary["product_sha256"], report_sha256=last["report"]))
    return common, products


def review(root, arch, anchor, folder):
    record = entry.inputs(root, anchor, arch)
    symbols = entry.symbols(root, arch)
    trace = (folder/"gdb.log").read_bytes()
    stages = entry.check_trace(trace, entry.addresses(symbols, arch))
    record.update(stages=stages, trace_sha256=sha(trace), checksums_sha256=anchor,
                  mode=f"direct-{arch}-tcg-no-userspace")
    check(json.loads((folder/"entry.json").read_bytes()) == record, "changed entry evidence")
    return record


def matrix(runs, batch, *, replay_pin=None, four_builders=False):
    common, products = prepare(runs, four_builders=four_builders)
    public = batch/"linux-public.json"
    if replay_pin is None:
        batch.mkdir(mode=0o700, parents=True, exist_ok=False)
    else:
        expected = pinned(public, replay_pin)
    boots = {}
    for guest in sorted(products):
        root, arch, anchor, binding = products[guest]
        folder = batch/guest
        if replay_pin is None:
            entry.smoke(root, anchor, folder, arch)
        boots[guest] = binding | review(root, arch, anchor, folder)
    result = dict(format="glenda-linux-matrix-1", origin="glenda-guest", remote=REMOTE,
                  **common, version="6.12", archive_sha256=linux.SHA256, boots=boots)
    if replay_pin is None:
        with public.open("x") as out:
            print(json.dumps(result, indent=2, sort_keys=True), file=out)
    else:
        check(result == expected, "replay differs")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("check", "boot", "replay"))
    parser.add_argument("--run", nargs=3, action="append", required=True,
                        metavar=("LINUX_DIR", "EVIDENCE_JSON", "EVIDENCE_SHA256"))
    parser.add_argument("--four-builders", action="store_true", help="also require a LoongArch64 build and boot")
    parser.add_argument("--batch", type=Path)
    parser.add_argument("--sha256", help="trusted SHA-256 of linux-public.json for replay")
    args = parser.parse_args()
    os.umask(0o077)
    try:
        check((args.mode == "replay") == (args.sha256 is not None), "wrong pin mode")
        if args.mode == "check":
            prepare(args.run, four_builders=args.four_builders)
            print("Verified", len(args.run), "guest Linux products")
            return
        check(args.batch is not None, "missing batch")
        matrix(args.run, args.batch, replay_pin=args.sha256, four_builders=args.four_builders)
        print("Verified", len(args.run), "Linux initialization traces", sha((args.batch/"linux-public.json").read_bytes()))
    except Exception as exc:
        parser.exit(1, f"Linux matrix verification failed ({type(exc).__name__})\n")


if __name__ == "__main__":
    main()
