"""Run the three Native ACK policies on one signed static Rootfs."""

import argparse
import json
from pathlib import Path
import re
import subprocess as sp
import tempfile

import smp
from qemu_platform import check, devices, firmware, kernel_args


def schedule(rounds, probe="ack", isolate=False):
    if probe == "static":
        check(rounds == 1 and not isolate, "static has a fixed default/checked pair")
        yield 0, 1, "default"
        yield 0, 4, "checked"
        return
    modes = ("checked", "ack-only" if isolate else "local", "gate")
    for i in range(rounds):
        for n in (4, 2, 8):
            start = (i + n.bit_length()) % 3
            for mode in modes[start:] + modes[:start]:
                yield i, n, mode


def rows(arch, probe, out, rounds, isolate=False):
    runs = []
    for i, n, mode in schedule(rounds, probe, isolate):
        r = smp.parse(arch, n, (out / f"{i}-{n}-{mode}.log").read_bytes(), False, probe)
        if mode == "default":
            check("queue" not in r, "unexpected single CPU sender")
            runs.append(r)
            continue
        q = r["queue"]
        check(q["policy"] == mode, "unexpected ACK policy")
        if isolate:
            check(all("methods" in g for g in r["gate"]), "missing gate method counters")
        if mode in ("checked", "ack-only"):
            check(any(c["direct"] for c in q["cpus"]), "no checked ACK shortcut")
            check(
                any(c["drained"] > c["direct"] for c in q["cpus"]), "no serialized delivery check"
            )
        runs.append(r)
    return runs


def replay(out):
    record = json.loads((out / "report.json").read_text())
    arch, probe, rounds = record["arch"], record["probe"], record["rounds"]
    check(
        arch in smp.PLATFORMS and probe in ("ack", "contention", "static") and rounds in (1, 3),
        "unknown experiment",
    )
    check(
        record["source_sha256"] == smp.sha(smp.workload(probe))
        and re.fullmatch("[0-9a-f]{64}", record["image_sha256"]),
        "source or image identity",
    )
    isolate = record.get("isolate", False)
    check(
        rows(arch, probe, out, rounds, isolate) == record["runs"], "summary differs from raw logs"
    )
    raw = (out / "0-4-checked.log").read_bytes()
    variants = [
        raw.replace(b"mode=checked", b"mode=local"),
        raw.replace(b"NATIVE_ACK cpu=0", b"NATIVE_ACK cpu=1"),
        re.sub(rb"direct=\d+", b"direct=999999999", raw, count=1),
    ]
    if isolate:
        variants.append(raw.replace(b"kind=submit entries=", b"kind=submit entries=999999"))
    if probe == "static":
        variants.append(raw.replace(b"SIGNAL pid=1 tid=1", b"SIGNAL pid=1 tid=2", 1))
    if probe == "ack":
        variants.extend(
            (
                raw.replace(b"cancelled=4", b"cancelled=3"),
                raw.replace(b"stale=7", b"stale=6"),
                raw.replace(b"SIGNAL pid=1 tid=66", b"SIGNAL pid=1 tid=2"),
            )
        )
    cases = [(raw, changed) for changed in variants]
    if isolate:
        ack_only = (out / "0-4-ack-only.log").read_bytes()
        cases.extend(
            (ack_only, ack_only.replace(key, key + b"9", 1)) for key in (b"accepted=", b"attempts=")
        )
    for original, changed in cases:
        check(changed != original, "ineffective parser mutation")
        try:
            smp.parse(arch, 4, changed, False, probe)
        except RuntimeError:
            continue
        raise RuntimeError("accepted invalid slot generation, completion or ACK counts")
    print(f"{arch} {probe} {len(record['runs'])} boots verified")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--arch", choices=smp.PLATFORMS, default="x86_64")
    p.add_argument("--probe", choices=("ack", "contention", "static"), default="ack")
    p.add_argument("--rounds", choices=(1, 3), type=int, default=1)
    p.add_argument("--isolate", action="store_true", help="replace local with ack-only")
    p.add_argument("--glenda", default="glenda")
    p.add_argument("--report", type=Path)
    group = p.add_mutually_exclusive_group(required=True)
    for name in ("image", "replay", "sdk"):
        group.add_argument("--" + name, type=Path)
    a = p.parse_args()
    if a.replay:
        return replay(a.replay)
    if not a.report:
        p.error("--report is required for guest execution")
    if a.probe == "static" and (a.isolate or a.rounds != 1):
        p.error("static uses one default/checked pair")
    a.report.mkdir(parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory() as t:
        image = (
            a.image.resolve()
            if a.image
            else smp.build(a.sdk.resolve(), a.glenda, a.arch, Path(t), False, a.probe)
        )
        digest = smp.sha(image)
        for i, n, mode in schedule(a.rounds, a.probe, a.isolate):
            with tempfile.TemporaryDirectory() as private:
                cmd = (
                    firmware(a.arch, image, Path(private), n)
                    + devices(a.arch, None)
                    + ([] if mode == "default" else kernel_args("glenda.native.queue=" + mode))
                )
                with (a.report / f"{i}-{n}-{mode}.log").open("xb") as f:
                    sp.run(
                        cmd, stdin=sp.DEVNULL, stdout=f, stderr=sp.STDOUT, timeout=120, check=True
                    )
        check(smp.sha(image) == digest, "changed image")
        report = dict(
            arch=a.arch,
            probe=a.probe,
            rounds=a.rounds,
            source_sha256=smp.sha(smp.workload(a.probe)),
            image_sha256=digest,
            isolate=a.isolate,
            runs=rows(a.arch, a.probe, a.report, a.rounds, a.isolate),
        )
        (a.report / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    replay(a.report)


if __name__ == "__main__":
    main()
