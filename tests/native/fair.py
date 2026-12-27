"""Compare wake policies in the same Native Rootfs contention image."""

import argparse
import json
from pathlib import Path
import re
import subprocess as sp
import tempfile
import time

import smp
from qemu_platform import check, devices, firmware, kernel_args


def plan(rounds):
    check(1 <= rounds <= 12, "rounds out of range")
    counts = (2, 4, 8)
    for trial in range(rounds):
        start = trial % len(counts)
        for n in counts[start:] + counts[:start]:
            for policy in ("round", "hint") if trial % 2 == 0 else ("hint", "round"):
                yield trial, n, policy, f"{trial}-{n}-{policy}.log"


def audit(arch, n, policy, log):
    r = smp.parse(arch, n, log, False, "contention")
    matches = re.findall(
        r"^GLENDA:NATIVE_WAKE policy=(round|hint) probes=(\d+) clears=(\d+) claimed=(\d+) changed=(\d+)\r?$",
        log.decode(errors="replace"),
        re.M,
    )
    check(len(matches) == 1 and matches[0][0] == policy, "wrong wake policy")
    probes, clears, claimed, changed = map(int, matches[0][1:])
    if policy == "round":
        check(not (probes or clears or claimed or changed), "unexpected wake hints")
    else:
        check(
            probes > 0
            and 0 < claimed <= clears
            and changed <= probes
            and 2 * changed <= clears + n,
            "invalid hint counters",
        )
    check(r.get("idle_calls", {}).get("alarms") == 0, "missing notification evidence")
    return dict(policy=policy, probes=probes, clears=clears, claimed=claimed, changed=changed, **r)


OPTIONS = {
    "default": "",
    "invalid": "glenda.native.wake=other",
    "duplicate": "glenda.native.wake=hint glenda.native.wake=round",
}


def audit_options(arch, out):
    result = {}
    for name in OPTIONS:
        path = out / f"{name}.log"
        log = path.read_bytes()
        if name == "default":
            audit(arch, 2, "round", log)
        else:
            check(
                [line for line in log.splitlines() if line.startswith(b"GLENDA:FAIL")]
                == [f"GLENDA:FAIL {name} Native wake policy".encode()]
                and b"GLENDA:THREAD started" not in log
                and b"GLENDA:NATIVE EXIT" not in log,
                "unexpected policy rejection",
            )
        result[name] = smp.sha(path)
    return result


def replay(out):
    record = json.loads((out / "report.json").read_text())
    check(record["source_sha256"] == smp.sha(smp.workload("contention")), "workload changed")
    rows = []
    for trial, n, policy, name in plan(record["rounds"]):
        log = (out / name).read_bytes()
        rows.append(dict(trial=trial, **audit(record["arch"], n, policy, log)))
        try:
            audit(record["arch"], n, "round" if policy == "hint" else "hint", log)
        except RuntimeError:
            continue
        raise RuntimeError("wrong policy accepted")
    check(rows == record["runs"], "wake report mismatch")
    if "options" in record:
        check(audit_options(record["arch"], out) == record["options"], "options evidence mismatch")
    print(record["arch"], len(rows), "verified")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--arch", choices=smp.PLATFORMS, default="x86_64")
    p.add_argument("--check-options", action="store_true")
    p.add_argument("--rounds", type=int, default=2)
    p.add_argument("--report", type=Path)
    p.add_argument("--glenda", default="glenda")
    p.add_argument("--min-memory-kib", type=int, default=0)
    g = p.add_mutually_exclusive_group(required=True)
    g.add_argument("--sdk", type=Path)
    g.add_argument("--image", type=Path)
    g.add_argument("--replay", type=Path)
    args = p.parse_args()
    if args.replay:
        return replay(args.replay)
    if not args.report:
        p.error("--report required")
    args.report.mkdir(parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory() as td:
        tmp = Path(td)
        image = (
            args.image.resolve()
            if args.image
            else smp.build(args.sdk.resolve(), args.glenda, args.arch, tmp, False, "contention")
        )
        record = dict(
            arch=args.arch,
            rounds=args.rounds,
            image_sha256=smp.sha(image),
            source_sha256=smp.sha(smp.workload("contention")),
            runs=[],
        )

        def run(n, name, line):
            while (
                args.min_memory_kib
                and int(Path("/proc/meminfo").read_text().split("MemAvailable:")[1].split()[0])
                < args.min_memory_kib
            ):
                time.sleep(3)
            cmd = firmware(args.arch, image, tmp, n) + devices(args.arch, None) + kernel_args(line)
            path = args.report / name
            with path.open("xb") as f:
                sp.run(cmd, stdin=sp.DEVNULL, stdout=f, stderr=sp.STDOUT, timeout=120, check=True)
            return path

        for trial, n, policy, name in plan(args.rounds):
            path = run(n, name, "glenda.native.wake=" + policy)
            r = audit(args.arch, n, policy, path.read_bytes())
            record["runs"].append(dict(trial=trial, **r))
            print(
                name,
                r["changed"],
                [x["first_half_jain"] for x in r["timing"]["rounds"]],
                flush=True,
            )
        if args.check_options:
            for name, line in OPTIONS.items():
                run(2, f"{name}.log", line)
            record["options"] = audit_options(args.arch, args.report)
        check(record["image_sha256"] == smp.sha(image), "image changed")
        (args.report / "report.json").write_text(json.dumps(record, indent=2) + "\n")
    replay(args.report)


if __name__ == "__main__":
    main()
