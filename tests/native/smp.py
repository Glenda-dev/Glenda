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


def parse(arch, n, log, dynamic=False):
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
    report = dict(cpus=n, requests=requests, log_sha256=hashlib.sha256(log).hexdigest())
    cpus = [
        list(map(int, r))
        for r in rows(r"GLENDA:NATIVE_CPU cpu=(\d+) calls=(\d+) timers=(\d+) idle=(\d+) ipi=(\d+)")
    ]
    if n == 1:
        check(not cpus and not rows("GLENDA:NATIVE_SMP .*"), "single CPU accounting")
        return report
    one(rf"online={n} boot_hwid=\d+")
    check(sorted(r[0] for r in cpus) == list(range(n)), "CPU evidence incomplete")
    for i, name in enumerate(("calls", "timers", "idle", "ipi"), 1):
        check(
            sum(r[i] > 0 for r in cpus) >= (2 if i in (1, 2) else 1),
            f"insufficient {name} evidence",
        )
        report[name] = [r[i] for r in sorted(cpus)]
    hz, ticks, a, b = one(r"GLENDA:NATIVE_SMP hz=(\d+) overlap=(\d+) a=([0-9,]+) b=([0-9,]+)")
    a, b = (list(map(int, t.split(","))) for t in (a, b))
    check(
        all(len(t) == 4 and t[0] < n and 1 <= t[1] <= 5 and t[2] < t[3] for t in (a, b)),
        "invalid interval",
    )
    check(a[0] != b[0] and a[1] != b[1], "same CPU or thread")
    check(
        min(a[3], b[3]) - max(a[2], b[2]) == int(ticks) and int(ticks) * 1000 >= int(hz) > 0,
        "require at least 1ms overlap",
    )
    report.update(hz=int(hz), overlap_ticks=int(ticks), a=a, b=b)
    return report


def build(sdk, glenda, arch, tmp, dynamic):
    stage = tmp / "root"
    sp.run(
        [ROOT / "tools/native/make-root.sh", sdk, stage, "pthread" if dynamic else "static"],
        check=True,
    )
    for isa in PLATFORMS:
        env = dict(os.environ, GLENDA_SYSROOT=str(sdk / f"fat-{isa}/sysroot"))
        sp.run(
            [
                ROOT / "tools/native/cc",
                *([] if dynamic else ["-static"]),
                "-O2",
                ROOT / "tests/native/smp.c",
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


def summary(arch, image, out, dynamic=False):
    return dict(
        arch=arch,
        dynamic=dynamic,
        image_sha256=sha(image),
        source_sha256=sha(ROOT / "tests/native/smp.c"),
        runs=[parse(arch, n, (out / f"{n}.log").read_bytes(), dynamic) for n in (1, 2, 4, 8)],
    )


def replay(out):
    record = json.loads((out / "report.json").read_text())
    check(record["source_sha256"] == sha(ROOT / "tests/native/smp.c"), "workload changed")
    expected = [
        parse(record["arch"], n, (out / f"{n}.log").read_bytes(), record["dynamic"])
        for n in (1, 2, 4, 8)
    ]
    check(expected == record["runs"], "report mismatch")
    # Reparse independently of the digest check. Reject a log claiming
    # serial execution, absence of timer preemption, or failed user checks.
    sample = (out / "4.log").read_bytes()
    for changed in (
        re.sub(rb"overlap=\d+", b"overlap=0", sample),
        re.sub(rb"timers=\d+", b"timers=0", sample),
        sample.replace(b"arithmetic=ok", b"arithmetic=bad"),
    ):
        try:
            parse(record["arch"], 4, changed, record["dynamic"])
        except RuntimeError:
            continue
        raise RuntimeError("mutated execution evidence accepted")
    print(record["arch"], "verified 1/2/4/8")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--arch", choices=PLATFORMS, default="x86_64")
    p.add_argument("--dynamic", action="store_true")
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
            else build(args.sdk.resolve(), args.glenda, args.arch, tmp, args.dynamic)
        )
        for n in (1, 2, 4, 8):
            cmd = firmware(args.arch, image, tmp, n) + devices(args.arch, None)
            with (args.report / f"{n}.log").open("wb") as f:
                sp.run(cmd, stdin=sp.DEVNULL, stdout=f, stderr=sp.STDOUT, check=True, timeout=120)
        record = summary(args.arch, image, args.report, args.dynamic)
        (args.report / "report.json").write_text(json.dumps(record, indent=2) + "\n")
    replay(args.report)


if __name__ == "__main__":
    main()
