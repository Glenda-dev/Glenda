#!/usr/bin/env python3
"""Replay supplemental Alpine boots against audit.py --authenticate output.
Pin the public JSON via --sha256 from a trusted channel. Requires mcopy.
The retained records establish consistency, not independent provenance.
"""
import argparse
import hashlib
import json
import math
from pathlib import Path
import re
import subprocess
import sys

sys.dont_write_bytecode = True
from accept import ARCHES, SUPPORTED, platform_for, BOOT_COUNT, digest, evidence_digest, media, read
from audit import sha
from console import clean, command_interval
import abort
import bindings


def check(ok):
    if not ok:
        raise ValueError("invalid supplemental evidence")


def main_report(public, expected):
    raw = public.read_bytes()
    anchor = hashlib.sha256(raw).hexdigest()
    check(expected is None or anchor == sha(expected))
    report = json.loads(raw)
    arches = set(report["results"])
    check(arches in (set(ARCHES), set(SUPPORTED)))
    check(report["status"] == "pass" and report["boot_count"] == sum(BOOT_COUNT.values()) * len(arches)
          and report.get("live", True) is True and report.get("same_revision", True) is True
          and report["offline_signature_recheck"] is True and report["physical"] == "not-run"
          and report["platform"] in {platform_for(arches, a) for a in ("tcg", "kvm")})
    for key in ("acceptance_sha256", "evidence_sha256", "product_sha256", "worktree_sha256",
                "image", "manifest", "binding_sha256"):
        sha(report[key])
    check(re.fullmatch("[0-9a-f]{40}", report["commit"]) and type(report["modified"]) is bool
          and report["resident_modules"] == 24 and report["service_bindings"] == 27)
    for result in report["results"].values():
        sha(result["root"])
        tests = result["tests"]
        check(set(tests) == set(BOOT_COUNT))
        for name, count in BOOT_COUNT.items():
            check(tests[name]["status"] == "pass" and tests[name]["boots"] == count)
            sha(tests[name]["sha256"])
    return report, anchor


def probe(path, suite, data):
    inputs = read(path/"input.json")
    command, exit_command = inputs
    end = exit_command["offset"]
    check(exit_command["data"] == "exit 0\n")
    text, status = command_interval(inputs, data, "/vmprobe")
    output = text[:status.start()].encode()
    marker = ("GLENDA_"+suite.upper()+"_PASS").encode()
    check(status[1] == "0" and command["data"].encode() in output and output.splitlines().count(marker) == 1
          and b"GLENDA:ENVIRONMENT_REAPED" in data[end:] and b"GLENDA:FAIL" not in data)
    if suite == "translation":
        addr, = re.findall(rb"GLENDA_TRANSLATION_ADDRESS (0x[0-9a-f]+)", output)
        faults = re.findall(rb"GLENDA:FAULT [^\n]*?addr=(0x[0-9a-f]+) write=(\w+) execute=(\w+)", output)
        check(data.count(b"GLENDA:FAULT ") == 4 and faults == [
            (addr,b"false",b"true"), (addr,b"true",b"false"),
            (addr,b"false",b"false"), (addr,b"false",b"false")])


def mutation(folder, case, row, report):
    disk = folder/"glenda.img"
    raw = (folder/"boot.index").read_bytes()
    old, new = (json.dumps(row[key], separators=(",", ":")).encode() for key in ("before", "after"))
    check(raw.count(new) == 1)
    original = raw.replace(new, old)
    check(hashlib.sha256(original).hexdigest() == report["manifest"]
          and json.loads(original)["bindings"]["catalog"] == report["binding_sha256"])
    _, before, after, reason = next(m for m in bindings.mutations(original) if m[0] == case)
    # media.read inherits stderr, which may expose private evidence paths.
    check((before, after) == (row["before"], row["after"]) and row["modified_sha256"] == digest(disk)
          and subprocess.check_output(["mcopy", "-i", f"{disk}@@1048576", "::/Glenda/boot.index", "-"],
                                      stderr=subprocess.DEVNULL) == raw)
    return reason, hashlib.sha256(raw).hexdigest()


def transcript(root, path, arch, product, manifest, expected_code):
    launch, end = read(path/"launch.json"), read(path/"result.json")
    log = path/"serial.log"
    data = log.read_bytes()
    h = hashlib.sha256(data).hexdigest()
    command = launch["command"]
    check(launch["arch"] == arch and launch["uefi"] == media.PLATFORMS[arch][1]
          and Path(command[0]).name == "qemu-system-"+arch and launch["image"] == product
          and launch["manifest"] == manifest and end["serial"] == h
          and type(end["returncode"]) is int and end["returncode"] == expected_code
          and type(end["seconds"]) in (float,int) and math.isfinite(end["seconds"])
          and end["seconds"] > 0)
    # All boots must come from one collection, even when it was moved for replay.
    prefix = "if=pflash,format=raw,file="
    origin, = [arg[len(prefix):] for arg in command if arg.startswith(prefix)]
    suffix = "/" + str(path.relative_to(root)/f"{arch}-vars.fd")
    check(origin.endswith(suffix))
    check(data.splitlines().count(b"GLENDA:ENTRY") == 1
          and clean(data) == (path/"console.log").read_bytes())
    return data, h, launch["layer"], end["layer"], origin[:-len(suffix)]


def audit(root, public, expected=None):
    report, anchor = main_report(public, expected)
    image, index = report["image"], report["manifest"]
    tree = evidence_digest(root)
    seen, origins, results = set(), set(), {}
    rows = {s:read(root/s/"results.json") for s in ("bindings","abort")}
    arches = sorted(report["results"])
    check(len(rows["bindings"]) == 3 * len(arches) and len(rows["abort"]) == 2 * len(arches))

    def boot(path, name, expected_code=0, product=image, manifest=index):
        data, h, start, end, origin = transcript(root, path, arch, product, manifest, expected_code)
        if arch == "x86_64":
            command = read(path/"launch.json")["command"]
            check(command.count("-accel") == 1 and report["platform"] ==
                  platform_for(arches, command[command.index("-accel")+1]))
        origins.add(origin)
        seen.add(path/"serial.log")
        if product == image:
            sha(start)
            sha(end)
        results[arch][name] = dict(serial_sha256=h, returncode=expected_code)
        return data, start, end

    for arch in arches:
        results[arch] = {}
        source = report["results"][arch]["root"]
        for suite in ("context","translation","vector"):
            path = root/suite/arch/"run"
            data, _, _ = boot(path, suite)
            probe(path, suite, data)
        for suite, cases in (("bindings",("catalog","vfs","device")), ("abort",("capacity","checksum"))):
            for case in cases:
                row, = [r for r in rows[suite] if r["arch"] == arch and r["case"] == case]
                path = root/suite/case/arch
                log = path/"serial.log"
                check(row["serial"] == f"{case}/{arch}/serial.log" and row["serial_sha256"] == digest(log))
                modified = sha(row["modified_sha256"])
                if suite == "abort":
                    reason = "root device capacity" if case == "capacity" else "volume replay"
                    _, start, end = boot(path, case)
                    check(source == row["original_sha256"] != modified == start == end
                          and abort.verify(log,case,"GLENDA:FAIL "+reason) == row["events"])
                else:
                    check(image == row["original_sha256"] != modified)
                    reason, manifest = mutation(path.parent, case, row, report)
                    data, start, end = boot(path, case, 0, modified, manifest)
                    lines = data.splitlines()
                    failure = ("GLENDA:FAIL "+reason).encode()
                    check(start is end is None and [line for line in lines if line.startswith(b"GLENDA:FAIL")] == [failure]
                          and lines.index(b"GLENDA:ENTRY") < lines.index(failure)
                          and not re.search(rb"GLENDA:(?:APPROVED|MODULE|RESIDENT|BLOCK_READ|USER|PASS|ROOT_AUTHORIZED|MOUNT|IMAGE)", data))
                check(row["expected"] == "GLENDA:FAIL "+reason)
                results[arch][case]["expected_rejection"] = reason

        path = root/"mounted"/arch
        m = read(path/"mounted.json")
        a, start, cut = boot(path/"A","mounted_A",-9)
        b, restart, end = boot(path/"B","mounted_B")
        first, dirty, last = (m[k] for k in ("before","mounted","recovered"))
        token = m["token"].encode()
        check(re.fullmatch(rb"sync_[a-f0-9]{32}",token) and m["arch"] == arch and m["image"] == image
              and source == m["initial"] == start != cut == m["interrupted"] == restart != end == m["final"]
              and first["needs_recovery"] is False and dirty["needs_recovery"] is True
              and last["needs_recovery"] is False and first["sequence"] != dirty["sequence"]
              and sha(first["home_sha256"]) != sha(dirty["home_sha256"])
              and last["start"] == 0 and type(m["fsck"]) is int and m["fsck"] == 0
              and b"Pass 5: Checking group summary information" in (path/"fsck.log").read_bytes().splitlines())
        check(a.index(b"echo "+token) < a.index(b"/ # sync;") < a.index(b"GLENDA:COMMIT ")
              < a.index(b"GLENDA:FLUSH status=0") and b"ENVIRONMENT_REAPED" not in a
              and token in b.splitlines() and b.index(b"GLENDA:JOURNAL status=0") < b.index(token)
              < b.index(b"GLENDA:ENVIRONMENT_REAPED") and b"GLENDA:FAIL" not in a+b)
        results[arch]["mounted_B"].update(checkpoint_recovered=True,fsck=0,interrupted_sha256=cut)
    check(len(origins) == 1 and len(seen) == 10 * len(arches))
    for name in ("serial.log", "launch.json", "result.json"):
        check({path.with_name(name) for path in seen} == set(root.rglob(name)))
    return dict(status="pass", boot_count=len(seen), image=image, manifest=index, public_sha256=anchor,
                evidence_sha256=tree, results=results)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("public", type=Path)
    parser.add_argument("--sha256", help="trusted SHA-256 of audited public JSON")
    parser.add_argument("--output", type=Path, help="new file outside evidence (default stdout)")
    args = parser.parse_args()
    try:
        root = args.directory.resolve(strict=True)
        check(not args.output or not args.output.resolve().is_relative_to(root))
        summary = json.dumps(audit(root, args.public, args.sha256), indent=2, allow_nan=False)
        if args.output:
            with args.output.open("x") as stream:
                print(summary, file=stream)
        else:
            print(summary)
    except Exception:
        parser.exit(1, "supplement audit failed: invalid evidence, digest or output\n")


if __name__ == "__main__":
    main()
