"""Audit per-CPU Native ring accounting and independent submit spans."""

import argparse
import json
from pathlib import Path
import re
import subprocess as sp
import tempfile

import smp


def audit(n, rows, tids, requests, check):
    cpus = []
    policies = set()
    fields = ("attempts", "local", "ticks", "errors", "accepted", "acks", "gate")
    pattern = " ".join(key + r"=(\d+)" for key in fields)
    for cpu, mode, *values in rows(
        r"GLENDA:NATIVE_QUEUE cpu=(\d+) mode=(gate|local|checked|ack-only) " + pattern
    ):
        c = dict(cpu=int(cpu), **dict(zip(fields, map(int, values))))
        check(
            c["local"] <= c["attempts"]
            and max(c["errors"], c["acks"], c["gate"]) <= c["local"]
            and c["accepted"] <= 16 * c["local"],
            "invalid sender accounting",
        )
        policies.add(mode)
        cpus.append(c)
    check(
        n > 1 and sorted(c["cpu"] for c in cpus) == list(range(n)) and len(policies) == 1,
        "incomplete sender census",
    )
    mode = policies.pop()
    if mode == "gate":
        check(not any(c[k] for c in cpus for k in fields), "unexpected local admission")
    elif mode == "ack-only":
        check(
            all(c["accepted"] == 0 and c["acks"] + c["errors"] == c["local"] for c in cpus)
            and any(c["acks"] for c in cpus),
            "non-ACK local operation",
        )
    else:
        check(
            0 < sum(c["accepted"] for c in cpus) <= requests and any(c["ticks"] for c in cpus),
            "missing local submission",
        )
    ack = rows(r"GLENDA:NATIVE_ACK cpu=(\d+) drained=(\d+) direct=(\d+) changed=(\d+)")
    if mode in ("checked", "ack-only"):
        check(sorted(int(a[0]) for a in ack) == list(range(n)), "missing ACK lanes")
        for c, row in zip(
            sorted(cpus, key=lambda x: x["cpu"]), sorted(ack, key=lambda x: int(x[0]))
        ):
            _, drained, direct, changed = map(int, row)
            check(
                direct + changed <= drained <= c["acks"]
                and direct <= c["local"] - c["gate"]
                and drained - direct <= c["gate"],
                "invalid ACK disposition",
            )
            if mode == "ack-only":
                check(c["gate"] == drained - direct, "unexpected ACK handover")
            c.update(drained=drained, direct=direct, changed=changed)
    else:
        check(not ack, "unexpected ACK lanes")
    samples = []
    for left, right in rows(r"GLENDA:NATIVE_SEND a=([0-9,]+) b=([0-9,]+)"):
        a, b = (list(map(int, x.split(","))) for x in (left, right))
        check(
            mode in ("local", "checked")
            and all(len(x) == 4 and x[0] < n and x[1] in tids and x[2] < x[3] for x in (a, b)),
            "invalid submit interval",
        )
        ticks = min(a[3], b[3]) - max(a[2], b[2])
        check(ticks > 0 and a[0] != b[0] and a[1] % 64 != b[1] % 64, "serialized submit")
        samples.append(dict(a=a, b=b, ticks=ticks))
    return dict(policy=mode, cpus=cpus, overlap=samples)


def schedule():
    for n in (4, 2, 8):
        for policy in ("local", "gate") if n != 2 else ("gate", "local"):
            yield n, policy


def rows(arch, probe, out):
    rounds = []
    for n, policy in schedule():
        run = smp.parse(arch, n, (out / f"{n}-{policy}.log").read_bytes(), False, probe)
        q = run.get("queue", {})
        smp.check(q.get("policy") == policy, "unexpected sender policy")
        if policy == "local" and probe in ("queue", "batch"):
            smp.check(
                sum(c["local"] - c["gate"] for c in q["cpus"]) > 0
                and any(c["errors"] for c in q["cpus"]),
                "no local return or negative case",
            )
        rounds.append(run)
    if probe == "queue":
        smp.check(
            any(r["queue"]["overlap"] for r in rounds), "no independent submit overlap across sweep"
        )
    return rounds


def replay(out):
    record = json.loads((out / "report.json").read_text())
    arch, probe = record["arch"], record["probe"]
    smp.check(
        record["source_sha256"] == smp.sha(smp.workload(probe))
        and re.fullmatch("[0-9a-f]{64}", record["image_sha256"]),
        "invalid source or image identity",
    )
    runs = rows(arch, probe, out)
    smp.check(runs == record["runs"], "sender report differs from logs")
    sample = (out / "4-local.log").read_bytes()
    changes = [
        sample.replace(b"mode=local", b"mode=gate"),
        sample.replace(b"NATIVE_QUEUE cpu=0", b"NATIVE_QUEUE cpu=1"),
    ]
    if probe == "queue":
        changes.append(sample.replace(b"verified=6144", b"verified=6143"))
    for changed in changes:
        smp.check(changed != sample, "ineffective mutation")
        try:
            smp.parse(arch, 4, changed, False, probe)
        except RuntimeError:
            continue
        raise RuntimeError("unexpected sender mutation acceptance")
    for r in runs:
        if r["queue"]["overlap"]:
            n = r["cpus"]
            raw = (out / f"{n}-local.log").read_bytes()
            invalid = re.sub(
                rb"GLENDA:NATIVE_SEND a=(\S+) b=\S+", rb"GLENDA:NATIVE_SEND a=\1 b=\1", raw, count=1
            )
            smp.check(raw != invalid, "ineffective overlap mutation")
            try:
                smp.parse(arch, n, invalid, False, probe)
            except RuntimeError:
                break
            raise RuntimeError("accepted same CPU overlap")
    print(f"{arch} {probe} sender sweep verified")


def main():
    from qemu_platform import devices, firmware, kernel_args

    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--arch", choices=smp.PLATFORMS, default="x86_64")
    p.add_argument(
        "--probe",
        choices=("queue", "batch", "route", "unbound", "owner", "contention"),
        default="queue",
    )
    p.add_argument("--glenda", default="glenda")
    p.add_argument("--report", type=Path)
    group = p.add_mutually_exclusive_group(required=True)
    for name in ("sdk", "image", "replay"):
        group.add_argument("--" + name, type=Path)
    args = p.parse_args()
    if args.replay:
        return replay(args.replay)
    out = args.report
    if not out:
        p.error("use --report with --sdk or --image")
    out.mkdir(parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory() as tmp:
        image = (
            args.image.resolve()
            if args.image
            else smp.build(args.sdk.resolve(), args.glenda, args.arch, Path(tmp), False, args.probe)
        )
        digest = smp.sha(image)
        for n, policy in schedule():
            with tempfile.TemporaryDirectory() as temp:
                cmd = (
                    firmware(args.arch, image, Path(temp), n)
                    + devices(args.arch, None)
                    + kernel_args("glenda.native.queue=" + policy)
                )
                with (out / f"{n}-{policy}.log").open("xb") as f:
                    sp.run(
                        cmd, stdin=sp.DEVNULL, stdout=f, stderr=sp.STDOUT, check=True, timeout=120
                    )
        smp.check(smp.sha(image) == digest, "image changed during sweep")
        record = dict(
            arch=args.arch,
            probe=args.probe,
            source_sha256=smp.sha(smp.workload(args.probe)),
            image_sha256=digest,
            runs=rows(args.arch, args.probe, out),
        )
        (out / "report.json").write_text(json.dumps(record, indent=2) + "\n")
    replay(out)


if __name__ == "__main__":
    main()
