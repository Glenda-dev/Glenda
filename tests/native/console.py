#!/usr/bin/env python3
"""Exercise interactive BusyBox ash on the same four-ISA native image."""
from concurrent.futures import ThreadPoolExecutor
import argparse
import json
import os
from pathlib import Path
import re
import selectors
import subprocess
import tempfile
import time

from system import PLATFORMS, devices, digest, firmware


def exercise(arch, options):
    path = options.report / f"{arch}.log"
    with tempfile.TemporaryDirectory() as work, path.open("wb") as out:
        command = firmware(arch, options.image, Path(work), 1) + devices(arch, None)
        process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                   stderr=subprocess.STDOUT)
        try:
            with selectors.DefaultSelector() as poll:
                poll.register(process.stdout, selectors.EVENT_READ)
                def receive(marker):
                    data = bytearray()
                    end = time.monotonic() + options.timeout
                    while marker not in data:
                        left = end - time.monotonic()
                        if left <= 0 or not poll.select(left):
                            raise TimeoutError(f"{arch} no {marker!r}, see {path}")
                        chunk = os.read(process.stdout.fileno(), 65536)
                        if not chunk:
                            raise RuntimeError(f"{arch} premature shutdown, see {path}")
                        out.write(chunk)
                        out.flush()
                        data += chunk.replace(b"\r", b"")
                    return bytes(data)

                startup = receive(b"built-in shell (ash)")
                for needle in (b"GLENDA:NATIVE machine=", b"interpreter=true",
                               b"BusyBox v1.38.0", b"built-in shell (ash)"):
                    if needle not in startup:
                        raise RuntimeError(f"missing {needle!r} in {path}")
                checks = [
                    ("pwd", [b"\n/\n"]),
                    ("ls /etc", [b"\nissue\n", b"\ninit.d\n", b"\nglenda\n"]),
                    ("cat /etc/issue", [b"Buildroot 2026.11 / BusyBox 1.38.0 / Glenda native ABI v1"]),
                    ("sleep 1", [b"status=0 wait=0"]),
                    ("uname -sm", [b"Glenda " + arch.encode() + b"\n"]),
                ]
                for text, expected in checks:
                    process.stdin.write(text.encode() + b"\n")
                    process.stdin.flush()
                    answer = receive(b"\n# ")
                    if not all(item in answer for item in expected):
                        raise RuntimeError(f"{arch} unexpected result to {text!r}, see {path}")
                process.stdin.write(b"exit\n")
                process.stdin.flush()
                tail, _ = process.communicate(timeout=options.timeout)
                out.write(tail)
                if process.returncode != 0:
                    raise RuntimeError(f"QEMU failed, see {path}")
        finally:
            if process.poll() is None:
                process.kill()
                process.wait()
    data = path.read_bytes()
    if (any(msg in data for msg in (b"native fault", b"GLENDA:FAIL", b"linux-persona", b"Kernel panic"))
            or data.count(b"GLENDA:NATIVE EXIT status=0 ") != 1):
        raise RuntimeError(f"{arch} invalid native termination, see {path}")
    children = sorted(set(re.findall(rb"GLENDA:FORK parent=1 child=(\d+) ", data)))
    replaced = re.findall(rb"GLENDA:EXEC pid=(\d+) tid=\d+ epoch=2 ", data)
    if len(children) < 3 or len(set(replaced)) < 2 or not set(replaced) <= set(children):
        raise RuntimeError(f"{arch} missing fork or exec evidence, see {path}")
    for child in children:
        if data.count(b"GLENDA:PROCESS exit pid=" + child + b" status=0 wait=0") != 1:
            raise RuntimeError(f"{arch} uncollected child in {path}")
    return {"commands": [c for c, _ in checks], "fork": len(children),
            "exec": len(replaced), "log_sha256": digest(path)}


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("image", type=Path)
    p.add_argument("--report", required=True, type=Path)
    p.add_argument("--timeout", default=60, type=int)
    options = p.parse_args()
    options.report.mkdir(parents=True, exist_ok=True)
    result = {"esp_sha256": digest(options.image), "boots": {}}
    with ThreadPoolExecutor(max_workers=4) as pool:
        jobs = {a: pool.submit(exercise, a, options) for a in PLATFORMS}
        for arch, job in jobs.items():
            result["boots"][arch] = job.result()
            print(arch, "interactive shell OK", flush=True)
    if result["esp_sha256"] != digest(options.image):
        raise RuntimeError("the ESP changed during the test")
    (options.report / "console.json").write_text(json.dumps(result, indent=2) + "\n")
