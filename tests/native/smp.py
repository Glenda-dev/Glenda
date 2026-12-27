"""Build a signed Native Rootfs and audit its pthread execution on real guest CPUs."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess as sp
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tests/boot"))
from qemu_platform import PLATFORMS, check, devices, firmware  # noqa: E402


def sha(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def parse(arch, n, log, dynamic=False, probe="smp"):
    lines = log.decode(errors="replace").splitlines()

    def rows(pattern):
        return [m.groups() for line in lines if (m := re.fullmatch(pattern, line))]

    def one(pattern):
        values = rows(pattern)
        check(len(values) == 1, f"{n} cpus expected one {pattern}")
        return values[0]

    check(
        not any(
            "GLENDA:FAIL" in line or "native fault" in line or "panicked" in line for line in lines
        ),
        "guest failure",
    )
    one(
        rf"GLENDA:NATIVE machine={PLATFORMS[arch][0]} GNA1=\d+ B2=0x[0-9a-f]+ entry=0x[0-9a-f]+ interpreter={str(dynamic).lower()}"
    )
    prepared = rows(
        r"GLENDA:THREAD prepared tid=(\d+) stack=(0x[0-9a-f]+) size=\d+ rx=(0x[0-9a-f]+)"
    )
    if probe == "static":
        tids = {1, 2}
        check([tid for tid, _, _ in prepared] == ["2"], "unexpected static worker")
        signal = "GLENDA:SIGNAL pid=1 tid=1 sig=10 sender=1"
        started = "GLENDA:THREAD started tid=2"
        exited = "GLENDA:THREAD exit tid=2 status=0"
        done = "GLENDA:STATIC TLS signal pthread ok"
        events = [
            line
            for line in lines
            if line.startswith(("GLENDA:SIGNAL ", "GLENDA:THREAD started ", "GLENDA:THREAD exit "))
            or line == done
        ]
        check(events == [signal, started, exited, signal, done], "static signal delivery order")
    elif probe == "ack":
        ids = [2 + 64 * g for g in range(8)]
        tids = {1, *ids}
        check(
            [int(x[0]) for x in prepared] == ids and len({x[2] for x in prepared}) == 1,
            "missing ACK signal slot reuse",
        )
        for tid in ids:
            one(f"GLENDA:THREAD started tid={tid}")
            one(f"GLENDA:THREAD exit tid={tid} status=0")
        signals = rows(r"GLENDA:SIGNAL pid=1 tid=(\d+) sig=10 sender=1")
        check(
            [int(x[0]) for x in signals] == [tid for tid in ids for _ in range(13)]
            and len(rows("GLENDA:SIGNAL .*")) == 104,
            "missing, duplicate or misdirected signal",
        )
        one("native ack delivered=104 retired=8 stale=7 cancelled=4 joined=8")
    elif probe == "queue":
        tids = set(range(1, 6))
        check(
            [int(x[0]) for x in prepared] == [2, 3, 4, 5] and len({x[2] for x in prepared}) == 4,
            "queue windows",
        )
        for tid in range(2, 6):
            one(f"GLENDA:THREAD started tid={tid}")
            one(f"GLENDA:THREAD exit tid={tid} status=0")
        one("native queue verified=6144 stale=384 empty=384 joined=4")
    elif probe == "alarm":
        ids = [64 * gen + slot for gen in range(8) for slot in (2, 3)]
        check(
            [int(x[0]) for x in prepared] == ids and len({x[2] for x in prepared}) == 2,
            "alarm generations",
        )
        for tid in ids:
            one(f"GLENDA:THREAD started tid={tid}")
            one(f"GLENDA:THREAD exit tid={tid} status=0")
        one("native alarm earlier=8 cancelled=8 released=8 joined=16")
        tids = {1, *ids}
    elif probe in ("contention", "park"):
        ids = [2, 3, 4, 5, 66, 67, 68, 69]
        check(
            [int(x[0]) for x in prepared] == ids and len({x[2] for x in prepared}) == 4,
            "contention slot generations",
        )
        for tid in ids:
            one(f"GLENDA:THREAD started tid={tid}")
            one(f"GLENDA:THREAD exit tid={tid} status=0")
        if probe == "park":
            one("native park waves=2 timed=2 cancelled=2 broadcast=4 joined=8")
        else:
            one("native sync locks=256 handoffs=128 joined=8")
        tids = {1, *ids}
    elif probe in ("route", "unbound"):
        ids = [2, 66, 130, 194]
        check(
            [int(x[0]) for x in prepared] == ids and len({x[2] for x in prepared}) == 1,
            "route epoch reuse",
        )
        for tid in ids:
            one(f"GLENDA:THREAD started tid={tid}")
            one(f"GLENDA:THREAD exit tid={tid} status=0")
        if probe == "route":
            one("native route epochs=4 verified=64 bypass=4 denied=8")
        else:
            one("native route unbound=4 unchanged=4")
        tids = {1, *ids}
    elif probe == "batch":
        check(
            sorted(x[0] for x in prepared) == ["2", "3"]
            and len({x[2] for x in prepared}) == 2
            and len({x[1] for x in prepared}) == 2,
            "producer windows",
        )
        for tid in (2, 3):
            one(f"GLENDA:THREAD started tid={tid}")
            one(f"GLENDA:THREAD exit tid={tid} status=0")
        one("native batch pairs=2 rounds=8 depth=16 verified=418 waits=4 denied=2")
        tids = {1, 2, 3}
    elif probe == "window":
        check(len(prepared) == 1 and prepared[0][0] == "2", "unexpected producer")
        one("GLENDA:THREAD started tid=2")
        one("GLENDA:THREAD exit tid=2 status=0")
        one("native window observed=128 wraps=8 ack=ok")
        tids = {1, 2}
    elif probe == "owner":
        ids = {int(tid) for tid, _, _ in prepared}
        started = [int(tid) for (tid,) in rows(r"GLENDA:THREAD started tid=(\d+)")]
        exited = [int(tid) for (tid,) in rows(r"GLENDA:THREAD exit tid=(\d+) status=0")]
        check(
            len(ids) == len(prepared) == 36 and len(set(started)) == len(started) == 32,
            "preparation reuse or stale start",
        )
        check(sorted(started) == sorted(exited) and set(started) < ids, "thread exit mismatch")
        check(len({rx for _, _, rx in prepared}) == 3, "private windows failed to recycle")
        one("native owner-first=4 target-first=4 race=8 replay=once stack=retired")
        tids = {1, *started}
    else:
        tids = set(range(1, 6))
        check(
            sorted(x[0] for x in prepared) == list("2345")
            and len({x[1] for x in prepared}) == len({x[2] for x in prepared}) == 4,
            "distinct thread stacks and IPC windows",
        )
        for tid in range(2, 6):
            one(f"GLENDA:THREAD started tid={tid}")
            one(f"native worker {tid - 1} done")
            one(f"GLENDA:THREAD exit tid={tid} status=0")
        one("native joined=4 tls=ok arithmetic=ok")
    one("GLENDA:PROCESS exit pid=1 status=0 wait=0")
    requests = int(one(r"GLENDA:NATIVE EXIT status=0 requests=([1-9]\d*)")[0])
    if probe == "batch":
        check(requests >= 418, "missing requests")
    report = dict(cpus=n, requests=requests, log_sha256=hashlib.sha256(log).hexdigest())
    if probe == "queue":
        check(requests >= 6144, "missing independent calls")
        rounds = []
        last = 0
        for i, mode in enumerate(("primary", "mixed", "mixed", "primary")):
            points = list(map(int, one(rf"native queue {i} ([0-9 ]+)")[0].split()))
            check(
                len(points) == 8 and all(last <= x < y for x, y in zip(points[::2], points[1::2])),
                "invalid worker intervals",
            )
            elapsed = max(points[1::2]) - min(points[::2])
            rounds.append(
                dict(
                    mode=mode,
                    ns=points,
                    elapsed=elapsed,
                    operations=1536,
                    rate=round(1536e9 / elapsed, 2),
                )
            )
            last = max(points[1::2])
        report["waves"] = rounds
    if any(line.startswith("GLENDA:NATIVE_QUEUE ") for line in lines):
        from sender import audit

        report["queue"] = audit(n, rows, tids, requests, check)
    if any(line.startswith("GLENDA:NATIVE_IDLE ") for line in lines):
        alarms, notifications = map(
            int, one(r"GLENDA:NATIVE_IDLE alarms=(\d+) notifications=(\d+)")
        )
        check(n > 1, "single CPU idle accounting")
        if probe == "park":
            check(alarms and notifications, "park needs deadline and notification waits")
        if probe == "contention":
            check(alarms == 0 and notifications > 0, "untimed wait used a deadline")
        report["idle_calls"] = dict(alarms=alarms, notifications=notifications)
    if any(line.startswith("GLENDA:NATIVE_GATE ") for line in lines):
        names = (
            "cpu",
            "entries",
            "wait",
            "hold",
            "max_wait",
            "max_hold",
            "batches",
            "requests",
            "peak",
        )
        fields = " ".join(name + r"=(\d+)" for name in names)
        gates = [dict(zip(names, map(int, g))) for g in rows("GLENDA:NATIVE_GATE " + fields)]
        check(n > 1 and sorted(g["cpu"] for g in gates) == list(range(n)), "missing gate totals")
        check(sum(g["requests"] for g in gates) == requests, "gate requests mismatch")
        for g in gates:
            check(
                g["max_hold"] <= g["hold"]
                and g["max_wait"] <= g["wait"]
                and g["peak"] <= g["requests"]
                and g["batches"] <= g["entries"]
                and (g["peak"] > 1) == bool(g["batches"]),
                "invalid gate accounting",
            )
        if any(line.startswith("GLENDA:NATIVE_METHOD ") for line in lines):
            keys = ("entries", "wait", "hold", "max_wait", "max_hold")
            fields = " ".join(key + r"=(\d+)" for key in keys)
            kinds = ("submit", "ack", "other")
            check(len(rows("GLENDA:NATIVE_METHOD .*")) == n * len(kinds), "method census")
            for g in gates:
                methods = {}
                for kind in kinds:
                    values = one(f"GLENDA:NATIVE_METHOD cpu={g['cpu']} kind={kind} " + fields)
                    m = dict(zip(keys, map(int, values)))
                    check(
                        m["max_wait"] <= m["wait"]
                        and m["max_hold"] <= m["hold"]
                        and (m["entries"] or not (m["wait"] or m["hold"])),
                        "invalid method costs",
                    )
                    methods[kind] = m
                for key in keys:
                    aggregate = max if key.startswith("max_") else sum
                    check(aggregate(m[key] for m in methods.values()) == g[key], "method totals")
                g["methods"] = methods
            queue = report.get("queue", {})
            if queue.get("policy") == "ack-only":
                lanes = {c["cpu"]: c for c in queue["cpus"]}
                for g in gates:
                    c = lanes[g["cpu"]]
                    check(
                        c["attempts"] == g["methods"]["ack"]["entries"] + c["local"] - c["gate"],
                        "unreconciled ACK attempts",
                    )
            if probe == "contention" and queue:
                # The SDK sends one request per Submit. The final process
                # exit terminates the guest without a matching ACK.
                submits = sum(g["methods"]["submit"]["entries"] for g in gates)
                acks = sum(g["methods"]["ack"]["entries"] for g in gates)
                direct = sum(c.get("direct", 0) for c in queue["cpus"])
                check(submits == requests == acks + direct + 1, "pthread Submit/ACK mismatch")
        if probe == "batch":
            check(any(g["batches"] for g in gates), "no batched service")
        report["gate"] = gates
        if any(line.startswith(("GLENDA:NATIVE_DRAIN ", "GLENDA:NATIVE_PEAK ")) for line in lines):
            for g in gates:
                cpu = g["cpu"]
                for label, keys in (
                    ("drain", "count ticks targets"),
                    (
                        "peak_visit",
                        "kind method handle op before dispatch drains quiesce targets requests",
                    ),
                ):
                    marker = "DRAIN" if label == "drain" else "PEAK"
                    fields = " ".join(key + r"=(\d+)" for key in keys.split())
                    values = one(f"GLENDA:NATIVE_{marker} cpu={cpu} " + fields)
                    g[label] = dict(zip(keys.split(), map(int, values)))
                peak = g["peak_visit"]
                drain = g["drain"]
                check(
                    peak["kind"] in range(4)
                    and bool(g["max_hold"]) == bool(peak["kind"])
                    and peak["method"] in (0, 0x510, 0x511, 0x526, 0x407)
                    and peak["handle"] < 64
                    and peak["op"] < 256
                    and peak["before"] + peak["dispatch"] <= g["max_hold"]
                    and peak["requests"] <= g["peak"]
                    and peak["quiesce"] <= min(g["max_hold"], drain["ticks"])
                    and peak["targets"] <= drain["targets"]
                    and peak["drains"] <= drain["count"]
                    and drain["ticks"] <= g["hold"],
                    "invalid peak service sample",
                )
        earlier, moves = map(int, one(r"GLENDA:NATIVE_ALARM earlier=(\d+) moves=(\d+)"))
        report["alarm"] = dict(earlier=earlier, moves=moves)
    if probe == "alarm" and n > 1:
        a = report.get("alarm", {})
        check(a.get("earlier") and a.get("moves"), "missing earlier deadline or owner transfer")
        one("GLENDA:NATIVE_WAIT all_idle_pending=3")
        report["all_idle_pending"] = 3
    if probe == "park" and n > 1:
        one("GLENDA:NATIVE_WAIT all_idle_pending=5")
        report["all_idle_pending"] = 5
    if probe == "contention":
        from contention import audit

        report["timing"] = audit(one, rows, check)
    cpus = [
        list(map(int, r))
        for r in rows(r"GLENDA:NATIVE_CPU cpu=(\d+) calls=(\d+) timers=(\d+) idle=(\d+) ipi=(\d+)")
    ]
    if n == 1:
        check(not cpus and not rows("GLENDA:NATIVE_SMP .*"), "single CPU accounting")
        return report
    one(rf"online={n} boot_hwid=\d+")
    check(sorted(r[0] for r in cpus) == list(range(n)), "CPU evidence incomplete")
    if probe == "static":
        # The tiny TLS worker can finish before the parent resumes.
        check("gate" in report and "queue" in report, "missing static SMP counters")
        return report
    for i, name in enumerate(("calls", "timers", "idle", "ipi"), 1):
        check(
            (probe != "smp" and i != 1) or sum(r[i] > 0 for r in cpus) >= (2 if i in (1, 2) else 1),
            f"insufficient {name} evidence",
        )
        report[name] = [r[i] for r in sorted(cpus)]
    hz, ticks, a, b = one(r"GLENDA:NATIVE_SMP hz=(\d+) overlap=(\d+) a=([0-9,]+) b=([0-9,]+)")
    a, b = (list(map(int, t.split(","))) for t in (a, b))
    check(
        all(len(t) == 4 and t[0] < n and t[1] in tids and t[2] < t[3] for t in (a, b)),
        "invalid interval",
    )
    check(a[0] != b[0] and a[1] != b[1], "same CPU or thread")
    check(
        min(a[3], b[3]) - max(a[2], b[2]) == int(ticks)
        and int(hz) > 0
        and int(ticks) > 0
        and (probe != "smp" or int(ticks) * 1000 >= int(hz)),
        "insufficient guest overlap",
    )
    report.update(hz=int(hz), overlap_ticks=int(ticks), a=a, b=b)
    return report


def workload(probe):
    return ROOT / "tests/native" / ("route.c" if probe == "unbound" else f"{probe}.c")


def build(sdk, glenda, arch, tmp, dynamic, probe="smp"):
    stage = tmp / "root"
    sp.run(
        [ROOT / "tools/native/make-root.sh", sdk, stage, "pthread" if dynamic else "static"],
        check=True,
    )
    if probe in ("route", "queue"):
        (stage / "etc/glenda/grants").write_bytes(b"bind unix.process.identity\n")
    if probe == "unbound":
        check(not (stage / "etc/glenda/grants").exists(), "unexpected grants in unbound root")
    for isa in PLATFORMS:
        env = dict(os.environ, GLENDA_SYSROOT=str(sdk / f"fat-{isa}/sysroot"))
        sp.run(
            [
                ROOT / "tools/native/cc",
                *([] if dynamic else ["-static"]),
                *(["-DNO_GRANT"] if probe == "unbound" else []),
                "-O2",
                workload(probe),
                "-o",
                tmp / "worker",
            ],
            env=env,
            check=True,
        )
        sp.run(
            [
                "llvm-strip",
                *(
                    ["--strip-unneeded"]
                    if dynamic
                    else [
                        "--strip-all",
                        "--keep-symbol=__glenda_thread_start",
                        "--keep-symbol=__glenda_signal_start",
                    ]
                ),
                "-o",
                stage / isa / "init",
                tmp / "worker",
            ],
            check=True,
        )
    sp.run(
        [
            glenda,
            "--offline",
            "--config",
            f"{arch}-uefi-base",
            "image",
            "--release",
            "--dev-slice",
            "--rootfs",
            stage,
            "--image-dir",
            tmp / "image",
        ],
        cwd=ROOT,
        check=True,
    )
    return tmp / "image/glenda.img"


def summary(arch, image, out, dynamic=False, probe="smp"):
    return dict(
        arch=arch,
        dynamic=dynamic,
        owner=probe == "owner",
        window=probe == "window",
        batch=probe == "batch",
        contention=probe == "contention",
        park=probe == "park",
        alarm=probe == "alarm",
        ack=probe == "ack",
        queue=probe == "queue",
        route=probe == "route",
        unbound=probe == "unbound",
        image_sha256=sha(image),
        source_sha256=sha(workload(probe)),
        runs=[
            parse(arch, n, (out / f"{n}.log").read_bytes(), dynamic, probe) for n in (1, 2, 4, 8)
        ],
    )


def replay(out):
    record = json.loads((out / "report.json").read_text())
    modes = [
        name
        for name in (
            "owner",
            "window",
            "batch",
            "route",
            "unbound",
            "alarm",
            "ack",
            "queue",
            "park",
            "contention",
            "dynamic",
        )
        if record.get(name, False)
    ]
    check(len(modes) <= 1, "conflicting modes")
    probe = modes[0] if modes and modes[0] != "dynamic" else "smp"
    check(record["source_sha256"] == sha(workload(probe)), "workload changed")
    expected = [
        parse(record["arch"], n, (out / f"{n}.log").read_bytes(), record["dynamic"], probe)
        for n in (1, 2, 4, 8)
    ]
    check(expected == record["runs"], "report mismatch")
    # Reparse independently of the digest check. Reject a log claiming
    # serial execution, absence of timer preemption, or failed user checks.
    sample = (out / "4.log").read_bytes()
    markers = {
        "smp": b"arithmetic=ok",
        "owner": b"replay=once",
        "batch": b"verified=418",
        "contention": b"2320498688",
        "park": b"all_idle_pending=5",
        "alarm": b"all_idle_pending=3",
        "ack": b"delivered=104",
        "queue": b"verified=6144",
        "window": b"ack=ok",
        "route": b"bypass=4",
        "unbound": b"unchanged=4",
    }
    if "idle_calls" in expected[2] and probe in ("park", "contention"):
        mutated = re.sub(
            rb"alarms=\d+", b"alarms=1" if probe == "contention" else b"alarms=0", sample
        )
        try:
            parse(record["arch"], 4, mutated, record["dynamic"], probe)
        except RuntimeError:
            pass
        else:
            raise RuntimeError("mutated idle evidence accepted")
    if any("peak_visit" in g for g in expected[2].get("gate", [])):
        try:
            parse(
                record["arch"],
                4,
                sample.replace(b"NATIVE_PEAK cpu=0", b"NATIVE_PEAK cpu=1"),
                record["dynamic"],
                probe,
            )
        except RuntimeError:
            pass
        else:
            raise RuntimeError("mutated peak evidence accepted")
    if "gate" in expected[2]:
        for invalid in (
            sample.replace(b"NATIVE_GATE cpu=0", b"NATIVE_GATE cpu=1"),
            sample.replace(b"NATIVE_ALARM", b"NO_ALARM"),
        ):
            try:
                parse(record["arch"], 4, invalid, record["dynamic"], probe)
            except RuntimeError:
                continue
            raise RuntimeError("mutated gate evidence accepted")
    for changed in (
        re.sub(rb"overlap=\d+", b"overlap=0", sample),
        sample.replace(b"status=0", b"status=1")
        if probe != "smp"
        else re.sub(rb"timers=\d+", b"timers=0", sample),
        sample.replace(markers[probe], b"failed"),
    ):
        try:
            parse(record["arch"], 4, changed, record["dynamic"], probe)
        except RuntimeError:
            continue
        raise RuntimeError("mutated execution evidence accepted")
    print(record["arch"], "verified 1/2/4/8")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--arch", choices=PLATFORMS, default="x86_64")
    mode = p.add_mutually_exclusive_group()
    mode.add_argument("--dynamic", action="store_true")
    for name in (
        "owner",
        "window",
        "batch",
        "route",
        "unbound",
        "park",
        "alarm",
        "contention",
        "ack",
        "queue",
    ):
        mode.add_argument("--" + name, dest="probe", action="store_const", const=name)
    p.set_defaults(probe="smp")
    p.add_argument("--glenda", default="glenda")
    p.add_argument("--report", type=Path)
    g = p.add_mutually_exclusive_group(required=True)
    g.add_argument("--sdk", type=Path)
    g.add_argument("--image", type=Path)
    g.add_argument("--replay", type=Path)
    args = p.parse_args()
    if args.replay:
        return replay(args.replay)
    if not args.report:
        p.error("use --report with --sdk or --image")
    args.report.mkdir(parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory() as temp:
        tmp = Path(temp)
        image = (
            args.image.resolve()
            if args.image
            else build(args.sdk.resolve(), args.glenda, args.arch, tmp, args.dynamic, args.probe)
        )
        for n in (1, 2, 4, 8):
            cmd = firmware(args.arch, image, tmp, n) + devices(args.arch, None)
            with (args.report / f"{n}.log").open("wb") as f:
                sp.run(cmd, stdin=sp.DEVNULL, stdout=f, stderr=sp.STDOUT, check=True, timeout=120)
        record = summary(args.arch, image, args.report, args.dynamic, args.probe)
        (args.report / "report.json").write_text(json.dumps(record, indent=2) + "\n")
    replay(args.report)


if __name__ == "__main__":
    main()
