#!/usr/bin/env python3
"""Recompute compact, path-free runtime storage evidence without starting a VM."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys

sys.dont_write_bytecode = True
from plic_runtime import check
from runtime_platform import LABEL, controller

MACHINE = {"riscv64": 243, "aarch64": 183, "x86_64": 62, "loongarch64": 258}
PCI = ("x86_64", "loongarch64")
SCRIPTS = dict(worker="plic_worker", staged="plic_worker", journal="plic_journal",
               error="plic_error", cancel="plic_cancel", grant="msix_block")
STAMP = re.compile(r"GLENDA:IO_(PENDING|STORED) id=(\d+) slot=(\d+) tid=(\d+) generation=(\d+)")
RETURN = re.compile(r"GLENDA:IO_RESUME id=(\d+) slot=(\d+) tid=(\d+) turns=\d+ leases=\d+ "
                    r"peers=\d+ overlap=\d+ cancel=(\d+) status=(-?\d+)")


def unique(pairs):
    result = {}
    for key, value in pairs:
        check(key not in result, "duplicate JSON key")
        result[key] = value
    return result


def load(raw):
    return json.loads(raw, object_pairs_hook=unique)


def compact(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), allow_nan=False)


def replay(out, arch, kind, unbound=False):
    """Run exactly the production verifier, including its saved-summary comparison."""
    script = Path(__file__).with_name(SCRIPTS[kind] + ".py")
    cmd = [sys.executable, "-B", str(script), "--replay", str(out)]
    if unbound:
        cmd += ["--unbound", "--arch", arch]
    else:
        manifest = load((out / "inputs.json").read_bytes())
        check(manifest.get("arch") == arch, "wrong architecture in manifest")
        for key in ("image", "disk"):
            check(re.fullmatch("[0-9a-f]{64}", manifest[key]), "invalid image or disk digest")
    proc = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=90)
    check(proc.returncode == 0, f"{arch} {kind} replay failed")
    report = load(proc.stdout)
    if not unbound:
        check(report["inputs"] == manifest, "changed replay inputs")
    if kind == "grant":
        check(report["bound"] is (not unbound), "wrong grant association")
    return report


def epoch(lines):
    values = [int(m[1]) for line in lines if
              (m := re.fullmatch(r"GLENDA:PARTITION epoch=(\d+) roles=0x[0-9a-f]+", line))]
    check(len(values) == 1 and values[0] > 0, "ambiguous partition generation")
    return values[0]


def receipts(lines, dependent=False):
    """Reconstruct asynchronous clean flushes or the gated journal drain.

    With POLICY held, a finished pending call must be returned directly or
    parked before a new call can start. Parked calls may return out of order.
    """
    generation = epoch(lines)
    live = {}
    saved = {}
    active = None
    collected = finished = False
    issued = stores = delivered = 0
    for line in lines:
        if not line.startswith("GLENDA:"):
            continue
        if line.startswith(("GLENDA:IO_PENDING", "GLENDA:IO_STORED")):
            match = STAMP.fullmatch(line)
            check(match, "malformed receipt identity")
            request, slot, tid, gen = map(int, match.groups()[1:])
            check(gen == generation and slot > 0 and tid > 0, "stale binding")
            if match[1] == "PENDING":
                check(active is None and issued < request and slot not in live
                      and tid not in (v[1] for v in live.values()), "pending ownership collision")
                active = (request, slot, tid)
                live[slot] = (request, tid)
                issued = request
                collected = finished = False
            else:
                check(active == (request, slot, tid) and finished and slot not in saved,
                      "unmatched or premature stored receipt")
                saved[slot] = (request, tid)
                active = None
                stores += 1
        elif line.startswith("GLENDA:IO_RECEIPT ") and active:
            check(not finished and (not collected or dependent), "late or repeated device receipt")
            collected = True
        elif line.startswith("GLENDA:FLUSH ") and active:
            check(collected and not finished and line == "GLENDA:FLUSH status=0",
                  "flush before completion")
            finished = True
        elif line.startswith("GLENDA:IO_RESUME"):
            match = RETURN.fullmatch(line)
            check(match, "malformed continuation")
            request, slot, tid, cancel, status = map(int, match.groups())
            check(live.pop(slot, None) == (request, tid) and not cancel and status == 0,
                  "wrong receipt owner or status")
            if slot in saved:
                check(saved.pop(slot) == (request, tid), "wrong saved result")
            else:
                check(not dependent and active == (request, slot, tid) and finished,
                      "missing stored receipt or completion")
                active = None
            delivered += 1
    check(delivered and not live and not saved and active is None, "unreturned receipt")
    check(not dependent or stores == delivered == 1, "unrecorded dependent drain")
    return dict(stored=stores, delivered=delivered)


def mutations(lines, dependent=False):
    """Require semantic rejection independently of the saved log digest."""
    index = next((i for i, s in enumerate(lines) if s.startswith("GLENDA:IO_STORED ")), None)
    if index is None:
        check(not dependent, "missing dependent receipt")
        return 0
    original = lines[index]
    # If the owner returned immediately, removal alone could describe a valid
    # direct delivery. Prefer a park required by an intervening submission.
    required = dependent
    if not dependent:
        for i, s in enumerate(lines):
            if not s.startswith("GLENDA:IO_STORED "):
                continue
            request = STAMP.fullmatch(s)[2]
            later = next(t for t in lines[i+1:] if t.startswith(
                ("GLENDA:IO_PENDING ", f"GLENDA:IO_RESUME id={request} ")))
            if later.startswith("GLENDA:IO_PENDING "):
                index, original, required = i, s, True
                break
    bad = ([[]] if required else []) + [[original, original]]
    for key in ("id", "slot", "tid", "generation"):
        bad.append([re.sub(rf"\b{key}=(\d+)", lambda m: f"{key}={int(m[1])+1}", original)])
    variants = [lines[:index] + replacement + lines[index+1:] for replacement in bad]
    early = lines.copy()
    early.insert(next(i for i, s in enumerate(lines) if s.startswith("GLENDA:IO_PENDING ")),
                 early.pop(index))
    variants.append(early)
    # A consistent but stale pair must fail against the actual service epoch.
    stale = epoch(lines) + 1
    variants.append([re.sub(r"generation=\d+", f"generation={stale}", s)
                     if STAMP.fullmatch(s) else s for s in lines])
    for trial in variants:
        try:
            receipts(trial, dependent)
        except RuntimeError:
            continue
        raise RuntimeError("accepted inconsistent stored receipt")
    return len(variants)


def check_probe(out, name, arch):
    with (out / name).open("rb") as f:
        h = f.read(20)
    check(h[:6] == b"\x7fELF\x02\x01" and int.from_bytes(h[18:20], "little") == MACHINE[arch],
          "mismatched executable architecture")


def summarize(arch, paths, unbound=False):
    check(arch in LABEL, "unknown architecture")
    check(not unbound or "grant" in paths, "missing legacy grant")
    check("worker" in paths and "staged" in paths, "missing worker pair")
    extras = {"journal", "error", "cancel"}
    check(not (extras & paths.keys()) or extras <= paths.keys(), "partial diagnostic group")
    check("grant" not in paths or arch in PCI, "PCI grant on MMIO architecture")
    reports = {k: replay(out, arch, k, unbound and k == "grant") for k, out in paths.items()}
    base = reports["worker"]["inputs"]
    staged = reports["staged"]["inputs"]
    check("async_flush" not in base and "continuations" not in base and
          staged.get("async_flush") is True and staged.get("continuations") == 2,
          "expected worker and staged async matrices")
    check(type(base["size"]) is int and base["size"] > 0, "invalid volume size")
    for role in ("plic_runtime", "plic_worker"):
        check(base[role] == staged[role], "mixed probe builds")
        check_probe(paths["worker"], role, arch)
    for kind, report in reports.items():
        inputs = report["inputs"]
        if not (kind == "grant" and unbound):
            check((inputs["image"], inputs["disk"]) == (base["image"], base["disk"]),
                  "mixed images or volumes")
        if kind in ("staged", "grant"):
            check(inputs["size"] == base["size"], "inconsistent root size")
        if kind == "grant":
            check(inputs["probe"] == base["plic_runtime"], "mixed grant probe")
    rows = reports["worker"]["results"] + reports["staged"]["results"]
    check(len({r["log"] for r in rows}) == len(rows), "reused worker execution")
    clean, dirty = reports["staged"]["results"][:2]
    lines = (paths["staged"] / "clean.log").read_text(errors="replace").splitlines()
    controller(lines, arch)
    count = receipts(lines)
    check((count["stored"], count["delivered"]) == (clean["stored"], clean["continuations"]),
          "inconsistent continuation totals")
    rejected = mutations(lines)
    summary = dict(image=base["image"], disk=base["disk"], size=base["size"],
                   runs=len(rows), tickets=sum(r["tickets"] for r in rows),
                   vectors=sum(r["vectors"] for r in rows), workers=sum(r["worker"] for r in rows),
                   clean=dict(**count, peers=clean["peers"], overlap=clean["worker_overlap"]),
                   journal_resumes=dirty["continuations"])
    if "journal" in reports:
        for name in ("NORMAL", "DEPENDENT", "CANCEL"):
            out = paths["journal"] / name
            check_probe(out, "probe", arch)
            log = (out / "console.log").read_text(errors="replace").splitlines()
            if name == "DEPENDENT":
                receipts(log, True)
                rejected += mutations(log, True)
            else:
                check(not any(s.startswith("GLENDA:IO_STORED") for s in log),
                      "unexpected journal receipt")
        for name in ("unsupported", "writeback"):
            check_probe(paths["error"], name, arch)
        check_probe(paths["cancel"], "probe", arch)
        for log in (paths["error"] / "unsupported.log", paths["error"] / "writeback.log",
                    paths["cancel"] / "console.log"):
            check(not any(s.startswith("GLENDA:IO_STORED") for s in
                          log.read_text(errors="replace").splitlines()), "unexpected stored receipt")
        journal = reports["journal"]["results"]
        errors = reports["error"]["results"]
        cancel = reports["cancel"]["result"]
        summary["checks"] = dict(phases=[r["phases"] for r in journal],
                                 errno=[r["errno"] for r in errors],
                                 rejected_vectors=[r["rejected_vectors"] for r in errors],
                                 cancel_vectors=cancel["vectors"])
        summary["runs"] += len(journal) + len(errors) + 1
    if "grant" in reports:
        grant = reports["grant"]
        move, = [r for r in grant["results"] if r["case"] == "move"]
        summary["grant"] = dict(bound=not unbound, cases=len(grant["results"]),
                                vector=move["vector"], moved_tickets=move["tickets"])
        if not unbound:
            summary["grant"]["default_image"] = grant["inputs"]["default_image"]
    summary["stored_mutations_rejected"] = rejected
    summary["evidence"] = hashlib.sha256(compact(reports).encode()).hexdigest()
    return summary


def aggregate(groups, legacy, same=False):
    check(groups and legacy <= groups.keys(), "missing architecture group")
    result = {arch: summarize(arch, paths, arch in legacy) for arch, paths in sorted(groups.items())}
    images = {r["image"] for r in result.values()}
    defaults = {r["grant"]["default_image"] for r in result.values()
                if r.get("grant", {}).get("bound")}
    check(not same or (len(images) == 1 and len(defaults) <= 1 and not legacy),
          "unbound or mixed ESP collection")
    return dict(version=1, architectures=result, images=len(images),
                runtime_runs=sum(r["runs"] for r in result.values()),
                grant_runs=sum(r.get("grant", {}).get("cases", 0) for r in result.values()))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--suite", nargs=3, action="append", required=True,
                        metavar=("ARCH", "WORKER", "ASYNC"))
    parser.add_argument("--checks", nargs=4, action="append", default=[],
                        metavar=("ARCH", "JOURNAL", "ERROR", "CANCEL"))
    parser.add_argument("--grant", nargs=2, action="append", default=[], metavar=("ARCH", "DIR"))
    parser.add_argument("--unbound-grant", nargs=2, action="append", default=[],
                        metavar=("ARCH", "DIR"))
    parser.add_argument("--same-image", action="store_true")
    args = parser.parse_args()
    groups, legacy = {}, set()
    for entries, keys in ((args.suite, ("worker", "staged")),
                          (args.checks, ("journal", "error", "cancel")),
                          (args.grant, ("grant",)), (args.unbound_grant, ("grant",))):
        for arch, *dirs in entries:
            group = groups.setdefault(arch, {})
            check(group.keys().isdisjoint(keys), "duplicate architecture and role")
            group.update(zip(keys, map(Path, dirs)))
            if entries is args.unbound_grant:
                legacy.add(arch)
    print(compact(aggregate(groups, legacy, args.same_image)))


if __name__ == "__main__":
    try:
        main()
    except (KeyError, TypeError, ValueError, OSError, subprocess.TimeoutExpired):
        sys.exit("invalid or incomplete storage evidence")
    except RuntimeError as exc:
        sys.exit(str(exc))
