#!/usr/bin/env python3
"""Assemble and boot complete four-ISA Glenda images for N0 through N4."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
STAGE = ROOT / "tools/native/make-root.sh"
MACHINES = {"aarch64", "loongarch64", "riscv64", "x86_64"}
PROBES = {
    "read": (),
    "start": ("Glenda native musl TLS ok",),
    "dynamic": ("Glenda native musl TLS ok",),
    "threads": ("GLENDA:THREAD started",),
    "pthread": ("GLENDA:THREAD started",),
    "reuse": ("Glenda reuse 160+160 ok",),
    "ports": ("Glenda Port generations 160 ok",),
    "tls": ("GLENDA:THREAD started",),
    "limits": ("Glenda main cleanup ok",),
    "fork": ("Glenda native fork child ok",),
    "nginx-V": ("nginx version: nginx/1.30.9", "--crossbuild=Glenda:1:", "--with-threads"),
    "nginx-t": ("syntax is ok", "test is successful"),
    "nginx-T": ("# configuration file", "thread_pool files threads=2", "aio threads=files;", "sendfile off;"),
}
FAULTS = {
    "no-clock": ("--refuse", "incompatible native clock domain"),
    "no-threads": ("--status", "126"),
    "no-eventfd": ("--status", "31"),
    "no-ports": ("--status", "38"),
    "no-files": ("--status", "1"),
    "no-listen": ("--status", "1", "--expect", "bind() to 0.0.0.0:8080 failed (13"),
    "wrong-port": ("--status", "1", "--expect", "bind() to 0.0.0.0:8080 failed (13"),
    "no-nginx-clock": ("--refuse", "incompatible native clock domain"),
    "no-nginx-threads": ("--status", "126"),
    "no-nginx-library": ("--status", "1", "--expect", "ngx_missing_module.so", "--expect", "test failed"),
    "no-nginx-eventfd": ("--worker-fatal", "eventfd() failed (13: Permission denied)"),
    "no-nginx-quota": ("--worker-fatal", "pthread_create() failed (11: Resource temporarily unavailable)"),
}
SERVERS = {
    "shell": ("shell", "console", ()),
    "life": ("lifecycle", "http_check", ("--mode", "lifecycle")),
    "web": ("system", "http_check", ()),
    "send": ("system", "http_check", ("--sendfile",)),
    "bench-1": ("system", "http_check", ("--mode", "bench", "--requests", "100")),
    "bench-4": ("system", "http_check", ("--mode", "bench", "--concurrency", "4")),
}
MEASURE = {
    f"measure-{mode}-{asset}-{connections}": (
        "system", "http_check", ("--mode", "bench", "--requests", "10", "--asset", asset,
                                 "--concurrency", str(connections), *(("--sendfile",) if mode == "on" else ())))
    for mode in ("off", "on") for asset in ("index", "blocks") for connections in (1, 4)
}
ALL = [*PROBES, *SERVERS, *FAULTS]
SERVERS.update(MEASURE)


def check(command, log, **kwargs):
    with log.open("ab") as stream:
        subprocess.run(command, stdout=stream, stderr=subprocess.STDOUT, check=True, **kwargs)


def assemble(opts, case, tmp, fault_root):
    directory = opts.report / case
    directory.mkdir()
    log = directory / "build.log"
    runner = "system"
    if case in FAULTS:
        root = fault_root / case
        args = FAULTS[case]
    else:
        root = tmp / "root"
        program, runner, args = SERVERS.get(case, (case, runner, ()))
        flags = [program]
        if case in PROBES:
            args = tuple("--expect=" + needle for needle in PROBES[case])
            if case.startswith("nginx-"):
                flags = ["nginx", "-"+case[-1]]
        check([STAGE, opts.sdk, root, *flags], log,
              env=dict(os.environ, GLENDA_SENDFILE="on" if "--sendfile" in args else "off", GLENDA_NGINX_DEBUG="off"))
    media = tmp / "media"
    check([opts.glenda, "--config", "aarch64-uefi-base", "--offline", "image", "--release",
           "--rootfs", root, "--image-dir", media], log, cwd=opts.tree)
    if b"4 ISA(s), kernel FatELF SHA-256" not in log.read_bytes():
        raise RuntimeError("incomplete kernel")
    report = {"console": "console.json", "http_check": "report.json", "system": "native.json"}[runner]
    command = [sys.executable, "-B", HERE/(runner+".py"), media/"glenda.img",
               "--report", directory, "--timeout", str(opts.timeout), *args]
    return command, directory/report


def run_image(handle, case, command, report):
    with handle:
        check(command, report.parent/"test.log")
        result = json.loads(report.read_bytes())
        if set(result["boots"]) != MACHINES:
            raise RuntimeError("missing architecture")
        if case in PROBES:
            if any(row["interpreter"] != (case != "read") for row in result["boots"].values()):
                raise RuntimeError("unexpected interpreter status")
        return dict(report=report.name, sha256=sha256(report.read_bytes()).hexdigest())


def run(opts, cases, fault_root):
    results = {}

    def record(case, pending):
        try:
            results[case] = pending.result()
            print(case, "ok", flush=True)
        except Exception as exc:
            results[case] = {"error": str(exc)}
            print(case, "failed", exc, file=sys.stderr, flush=True)
        (opts.report/"suite.json").write_text(json.dumps(results, indent=2)+"\n")

    # One image builder and one boot group at a time. The next assembly can
    # overlap the previous four boots, with at most two temporary images.
    previous = None
    with ThreadPoolExecutor(max_workers=1) as pool:
        for case in cases:
            if case in FAULTS and not fault_root.exists():
                check([HERE/"negative.sh", opts.sdk, fault_root], opts.report/"negative.log")
            handle = tempfile.TemporaryDirectory(prefix="glenda-suite-")
            try:
                cmd, report = assemble(opts, case, Path(handle.name), fault_root)
            except Exception as exc:
                handle.cleanup()
                results[case] = {"error": str(exc)}
                print(case, "build failed", exc, file=sys.stderr, flush=True)
                continue
            if previous:
                record(*previous)
            previous = case, pool.submit(run_image, handle, case, cmd, report)
        if previous:
            record(*previous)
    (opts.report/"suite.json").write_text(json.dumps(results, indent=2)+"\n")
    if any("error" in item for item in results.values()):
        raise SystemExit("suite incomplete")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("sdk", type=Path, help="Buildroot output/glenda containing fat-<isa>")
    parser.add_argument("--glenda", type=Path, required=True)
    parser.add_argument("--tree", type=Path, help="Glenda source checkout, defaults to the CLI's enclosing tree")
    parser.add_argument("--report", type=Path, required=True)
    parser.add_argument("--timeout", type=int, default=100)
    parser.add_argument("--measure", action="store_true", help="add 10 requests per connection in eight configurations")
    parser.add_argument("--case", action="append", choices=[*ALL, *MEASURE])
    opts = parser.parse_args()
    opts.sdk = opts.sdk.resolve(strict=True)
    opts.glenda = opts.glenda.resolve(strict=True)
    opts.report = opts.report.resolve()
    opts.tree = opts.tree or next((p for p in opts.glenda.parents if (p/"Glenda.toml").exists()), ROOT)
    cases = list(opts.case or ALL)
    if opts.measure:
        cases.extend(MEASURE)
    if opts.timeout < 1 or len(cases) != len(set(cases)):
        parser.error("expected positive timeout and distinct case names")
    opts.report.mkdir(parents=True,exist_ok=False)
    with tempfile.TemporaryDirectory(prefix="glenda-denials-") as folder:
        run(opts, cases, Path(folder)/"roots")


if __name__ == "__main__":
    main()
