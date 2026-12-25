#!/usr/bin/env python3
"""Bind a live three-ISA run to a pinned tools/selfhost/evidence.py summary."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys

import accept
import audit
import supplement
from console import digest

ARCHES = frozenset(accept.SUPPORTED)
REMOTE = "https://github.com/Glenda-dev/Glenda.git"


class Invalid(ValueError):
    """Only fixed, non-sensitive diagnostics."""


def require(ok, message):
    if not ok:
        raise Invalid(message)


def pinned(path, expected):
    raw = path.read_bytes()
    require(hashlib.sha256(raw).hexdigest() == audit.sha(expected), "wrong evidence SHA-256")
    return json.loads(raw)


def validate(builder, product):
    require(builder["format"] == "glenda-builder-evidence-2" and builder["remote"] == REMOTE
            and builder["stopped_volume_rechecked"] is True, "unaudited builder")
    require(isinstance(builder.get("source_tree"), str)
            and re.fullmatch("[0-9a-f]{40}", builder["source_tree"])
            and type(builder.get("source_files")) is int and builder["source_files"] > 0,
            "missing stopped checkout verification")
    attempts = builder["attempts"]
    require(isinstance(attempts, list) and attempts, "missing attempts")
    last = attempts[-1]
    require(last["arch"] in ARCHES and re.fullmatch("[a-f0-9]{40}", last["commit"]),
            "invalid product source")
    pending = None
    for i, row in enumerate(attempts):
        require(row["workload"] == "glenda" and row["arch"] == last["arch"]
                and row["commit"] == last["commit"] and type(row["build_exit"]) is int
                and (row["build_exit"] == 0) == (i == len(attempts)-1), "wrong build attempt")
        for key in ("report", "log", "git_log", "serial", "bootstrap", "before_fsck"):
            audit.sha(row[key])
        if pending is None:
            require("recovered_from" not in row, "unexpected recovery claim")
        else:
            require(row.get("recovered_from") == pending, "wrong interrupted build report")
            pending = None
        if "interrupted" in row:
            require(row["interrupted"] is True and row["build_exit"] == 255
                    and type(row.get("returncode")) is int and row["returncode"] == -9
                    and isinstance(row.get("stopped_fsck"), str) and "after_fsck" not in row,
                    "invalid interrupted builder")
            audit.sha(row["stopped_fsck"])
            pending = row["report"]
        else:
            require("returncode" not in row and "stopped_fsck" not in row,
                    "unexpected interruption evidence")
    for key in ("report", "serial"):
        require(len({row[key] for row in attempts}) == len(attempts), "duplicate build attempt")
    require(isinstance(last.get("after_fsck"), str), "missing final filesystem check")
    audit.sha(last["after_fsck"])
    evidence = builder["product"]
    # Both rebuild.py and accept.py serialize inspect() using accept.write.
    # Include platform, emulator, firmware, catalog, presets and ELF digests.
    raw = (json.dumps(product, indent=2, ensure_ascii=False) + "\n").encode()
    require(hashlib.sha256(raw).hexdigest() == audit.sha(builder["product_sha256"])
            and product["image"] == audit.sha(evidence["image"]) != last["bootstrap"]
            and product["manifest"] == audit.sha(evidence["manifest"])
            and product["catalog"]["sha256"] == audit.sha(evidence["kernel_fatelf"])
            and evidence["modules"] == len(product["catalog"]["modules"]) == 24
            and evidence["routes"] == len(product["resolved"]) == 27
            and type(evidence["input_files"]) is int and evidence["input_files"] > 0,
            "image or product mismatch")
    audit.sha(evidence["input_manifest_sha256"])
    audit.sha(evidence["guest_script_sha256"])
    guest, stopped = evidence["guest_verified_inputs"], evidence["stopped_inputs_rechecked"]
    require(type(guest) is bool and type(stopped) is bool and guest != stopped,
            "missing or ambiguous dependency verification")
    boots = evidence["reboots"]
    require(set(boots) == set(product["products"]) == set(product["slices"]) == ARCHES,
            "expected all three architectures")
    for arch, boot in boots.items():
        for key in ("root", "after", "boot", "fsck"):
            audit.sha(boot[key])
        elfs = product["products"][arch]["elfs"]
        require(len(elfs) == 25 and elfs["system/kernel.elf"] == audit.sha(boot["kernel"])
                and product["slices"][arch]["loader_sha256"] == audit.sha(boot["loader"]),
                "guest reboot ELF or loader mismatch")
    require(len({boot["boot"] for boot in boots.values()}) == len(ARCHES), "duplicate reboot transcript")
    return dict(product_commit=last["commit"], builder_arch=last["arch"],
                source_tree=builder["source_tree"], source_files=builder["source_files"],
                product_sha256=builder["product_sha256"], image=product["image"],
                manifest=product["manifest"], platform=product["platform"])


def inspect(sealed):
    folder, evidence, anchor = sealed
    builder = pinned(Path(evidence), anchor)
    image = Path(folder).resolve(strict=True)
    # Never use console.products' fallback to a locally compiled ELF tree.
    require((image/"bin").is_dir() and all(not p.is_symlink() for p in image.rglob("*")),
            "missing or linked guest product")
    accept.media.media_arches(image)
    product = accept.inspect(image, sorted(ARCHES))
    return validate(builder, product) | dict(builder_evidence_sha256=anchor)


def run(args):
    require(len(args.arch) == len(ARCHES) and set(args.arch) == ARCHES, "three presets required")
    source = inspect(args.sealed)
    cmd = [sys.executable, "-B", str(Path(accept.__file__)), "--image", args.sealed[0], "--live"]
    for arch in args.arch:
        cmd.extend(["--arch", arch])
    if args.offline:
        cmd.append("--offline")
    subprocess.run(cmd, check=True)
    require(inspect(args.sealed) == source, "changed guest media")


def bind(source, main, extra, main_sha, extra_sha):
    require(main["boot_count"] == 63 and extra["boot_count"] == 30
            and main["status"] == extra["status"] == "pass"
            and main["same_revision"] is True and main["live"] is True
            and main["offline_signature_recheck"] is True
            and set(main["results"]) == set(extra["results"]) == ARCHES
            and main["platform"] == source["platform"]
            and main["product_sha256"] == source["product_sha256"]
            and main["image"] == extra["image"] == source["image"]
            and main["manifest"] == extra["manifest"] == source["manifest"]
            and extra["public_sha256"] == main_sha, "mixed or incomplete acceptance")
    return source | dict(format="glenda-sealed-alpine-1", status="pass", boot_count=93,
                         harness_commit=main["commit"], harness_modified=main["modified"],
                         harness_worktree_sha256=main["worktree_sha256"],
                         main_public_sha256=main_sha, supplement_public_sha256=extra_sha)


def review(batch, source, anchor, replay=False):
    public = batch/"main-public.json"
    main = pinned(public, anchor)
    require(audit.audit(batch/"main", main["acceptance_sha256"], authenticate=True) == main,
            "main replay differs")
    if not replay:
        require(accept.revision() == accept.read(batch/"main/acceptance.json")["revision"],
                "changed harness")
    path = batch/"supplement-public.json"
    extra_sha = digest(path)
    extra = pinned(path, extra_sha)
    require(supplement.audit(batch/"supplement", public, anchor) == extra,
            "supplement replay differs")
    return bind(source, main, extra, anchor, extra_sha)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("check", "main", "finish", "replay"))
    parser.add_argument("--sealed", nargs=3, metavar=("IMAGE", "BUILDER", "PIN"), required=True)
    parser.add_argument("--arch", action="append", choices=sorted(ARCHES), default=[])
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--batch", type=Path)
    parser.add_argument("--sha256", help="pinned main summary for finish, sealed summary for replay")
    args = parser.parse_args()
    try:
        if args.mode == "main":
            return run(args)
        source = inspect(args.sealed)
        if args.mode == "check":
            print("Verified guest product", source["product_commit"], source["image"])
            return
        require(args.batch and args.sha256, "batch and trusted SHA-256 required")
        path = args.batch/"sealed-public.json"
        if args.mode == "replay":
            record = pinned(path, args.sha256)
            require(review(args.batch, source, record["main_public_sha256"], True) == record,
                    "sealed summary differs")
        else:
            record = review(args.batch, source, args.sha256)
            with path.open("x") as stream:
                print(json.dumps(record, indent=2, sort_keys=True), file=stream)
        print("Verified sealed acceptance", digest(path))
    except Invalid as exc:
        parser.exit(1, f"invalid sealed acceptance: {exc}\n")
    except Exception as exc:
        # Private paths and serial output must never appear in a summary.
        parser.exit(1, f"invalid sealed acceptance ({type(exc).__name__})\n")


if __name__ == "__main__":
    main()
