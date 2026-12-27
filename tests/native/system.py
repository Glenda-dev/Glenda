#!/usr/bin/env python3
"""Boot one immutable multi-ISA ESP under four independent UEFI firmwares."""
import argparse
import concurrent.futures
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "boot"))
from qemu_platform import PLATFORMS, devices, firmware


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


WORKER_EXIT = b"worker process 2 exited with fatal code 2 and cannot be respawned"


def boot(arch, args):
    log = args.report / f"{arch}.log"
    with tempfile.TemporaryDirectory(prefix=f"native-{arch}-") as temp:
        command = firmware(arch, args.image, Path(temp), 1) + devices(arch, None)
        with log.open("wb") as out:
            if args.worker_fatal:
                # A fatal worker initialization failure deliberately leaves
                # the Nginx master alive. Wait for its waitpid report, not for
                # a shutdown or an artificial crash of the master.
                with subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=out,
                                      stderr=subprocess.STDOUT) as process:
                    try:
                        deadline = time.monotonic() + args.timeout
                        while WORKER_EXIT not in log.read_bytes():
                            if process.poll() is not None or time.monotonic() > deadline:
                                raise RuntimeError(f"missing master waitpid evidence in {log}")
                            time.sleep(.05)
                        if process.poll() is not None:
                            raise RuntimeError(f"master did not survive, see {log}")
                    finally:
                        if process.poll() is None:
                            process.terminate()
                            try:
                                process.wait(5)
                            except subprocess.TimeoutExpired:
                                process.kill()
                                process.wait()
            else:
                subprocess.run(command, stdin=subprocess.DEVNULL, stdout=out,
                               stderr=subprocess.STDOUT, check=True, timeout=args.timeout)
    return inspect_log(arch, log, args)


def inspect_log(arch, log, args):
    """Check all offline evidence, independently of the QEMU process exit."""
    output = log.read_bytes()
    machine = PLATFORMS[arch][0]
    start = re.findall(rb"GLENDA:NATIVE machine=(\d+) GNA1=(\d+) B2=0x46 entry=(0x[0-9a-f]+) interpreter=(true|false)", output)
    end = re.findall(rb"GLENDA:NATIVE EXIT status=(\d+) requests=(\d+)", output)
    if (b"GLENDA:SERVICE native-execution ready" not in output or
            any(s in output for s in (b"linux-persona", b"Kernel panic", b"native fault")) or
            any(s.encode() not in output for s in args.expect)):
        raise RuntimeError(f"{arch} missing evidence or unexpected fault, see {log}")
    if args.worker_fatal:
        stages = (b"GLENDA:FORK parent=1 child=2 ", args.worker_fatal.encode(),
                  b"GLENDA:PROCESS exit pid=2 status=2 wait=512", WORKER_EXIT)
        if (len(start)!=1 or int(start[0][0])!=machine or start[0][3]!=b"true" or end
                or any(output.count(marker) != 1 for marker in stages)
                or any(output.index(left) >= output.index(right) for left, right in zip(stages, stages[1:]))
                or b"GLENDA:PROCESS exit pid=1 " in output or b"GLENDA:FAIL" in output):
            raise RuntimeError(f"{arch} worker did not fail as expected, see {log}")
        return {"machine":machine,"worker_fatal":args.worker_fatal,"status":2,
                "master_survived":True,"log_sha256":digest(log)}
    if args.refuse:
        reasons = re.findall(rb"GLENDA:FAIL ([^\r\n]+)", output)
        if start or end or reasons != [args.refuse.encode()]:
            raise RuntimeError(f"{arch} expected refusal {args.refuse!r}, see {log}")
        return {"machine": machine, "refused": args.refuse, "log_sha256": digest(log)}
    if args.unbound:
        if (len(start) != 1 or int(start[0][0]) != machine or start[0][3] != b"false"
                or end != [(b"126", b"0")] or b"GLENDA:FAIL" in output
                or b"GLENDA:STATIC" in output or b"GLENDA:THREAD started" in output):
            raise RuntimeError(f"{arch} unauthorized static runtime, see {log}")
        return {"machine": machine, "interpreter": False, "requests": 0, "status": 126,
                "log_sha256": digest(log)}
    if (len(start) != 1 or int(start[0][0]) != machine or int(start[0][1]) < 64 or
            len(end) != 1 or int(end[0][0]) != args.status or not int(end[0][1]) or
            b"GLENDA:FAIL" in output):
        raise RuntimeError(f"{arch} did not complete native execution, see {log}")
    return {"machine": machine, "interpreter": start[0][3] == b"true",
            "requests": int(end[0][1]), "status": int(end[0][0]), "log_sha256": digest(log)}


def add_expectations(parser):
    parser.add_argument("--expect", action="append", default=[])
    outcome = parser.add_mutually_exclusive_group()
    outcome.add_argument("--status", type=int, default=0)
    outcome.add_argument("--worker-fatal", help="expect a fatal worker error and a surviving master")
    outcome.add_argument("--unbound", action="store_true", help="static CRT exits 126 without any service request")
    outcome.add_argument("--refuse", help="Exact startup refusal, before any user execution")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("image", type=Path)
    parser.add_argument("--report", type=Path, required=True)
    add_expectations(parser)
    parser.add_argument("--timeout", type=int, default=90)
    args = parser.parse_args()
    args.report.mkdir(parents=True, exist_ok=True)
    before = digest(args.image)
    result = {"esp_sha256": before, "boots": {}}
    broken = []
    with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
        jobs = {arch: pool.submit(boot, arch, args) for arch in PLATFORMS}
        for arch, future in jobs.items():
            try:
                result["boots"][arch] = future.result()
                print(arch, result["boots"][arch], flush=True)
            except (RuntimeError, OSError, subprocess.SubprocessError) as error:
                broken.append(arch)
                print(arch, error, file=sys.stderr)
    if before != digest(args.image):
        raise RuntimeError("the ESP changed between boots")
    (args.report / "native.json").write_text(json.dumps(result, indent=2)+"\n")
    if broken:
        raise SystemExit("failed on " + ", ".join(broken))


if __name__ == "__main__":
    main()
