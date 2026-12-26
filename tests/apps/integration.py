#!/usr/bin/env python3
"""Verify one immutable three-ISA image with independent web, SSH and ABI boots."""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time

from web_summary import digest, require, summarize

HERE = Path(__file__).resolve().parent
ARCHES = ("aarch64", "riscv64", "x86_64")
GROUPS = {"web": ["python3", "nginx"], "node": ["nodejs"]}


def run(base, image, arch, group, nginx_static=False, nginx_aio=False):
    dest = base / group / arch
    dest.parent.mkdir(parents=True, exist_ok=True)
    require(not dest.exists(), "use a fresh output directory")
    while int(Path("/proc/meminfo").read_text().split("MemAvailable:")[1].split()[0]) < 8 << 20:
        time.sleep(8)
    with tempfile.TemporaryDirectory(dir="/tmp") as temp, dest.with_suffix(".log").open("xb") as log:
        if group in GROUPS:
            cmd = [HERE / "web.py", arch, "--output", dest, "--trace", "--apps", *GROUPS[group]]
            if group == "node":
                cmd.append("--jitless")
            elif nginx_static:
                cmd.append("--nginx-static")
                if nginx_aio:
                    cmd.append("--nginx-aio")
        elif group == "openssh":
            cmd = [HERE.parent / "ssh/openssh.py", arch, "--output", dest]
        else:
            cmd = [HERE / "events.py", "abi", "--work", temp, "--arch", arch, "--execveat",
                   "--chroot", "--seccomp", "--rights", "--sigio"]
            if arch == "aarch64":
                cmd.append("--counter")
        print(arch, group, flush=True)
        try:
            subprocess.run([sys.executable, "-B", *cmd, "--image", image], check=True,
                           stdout=log, stderr=subprocess.STDOUT, env=dict(os.environ, TMPDIR=temp))
        finally:
            work = Path(temp) / "abi" / arch
            if group == "abi" and work.exists():
                shutil.copytree(work, dest, ignore=shutil.ignore_patterns("*.ext4"))


def replay(base, image, revision, nginx_static=False, nginx_aio=False):
    sha = digest(image / "glenda.img")
    command = [sys.executable, "-B", HERE.parent / "ssh/summarize.py", base,
               "--image", image, "--revision", revision]
    result = json.loads(subprocess.check_output(command))
    require(result["image_sha256"] == sha, "image changed")
    seen = set()
    for arch in ARCHES:
        item = result["runs"][arch]
        abi = base / "abi" / arch
        probes = json.loads((abi / "report.json").read_text())
        tests = {"sigio": "Unix stream SIGIO passed"}
        if arch == "aarch64":
            tests["counter"] = "ARM64 EL0 virtual counter only"
        commands = [json.loads(row) for row in (abi / "boot/commands.jsonl").read_text().splitlines()]
        for name, marker in tests.items():
            require(digest(abi / name) == probes[name] and
                    sum(row["command"] == "/" + name and row["exit"] == 0 and
                        marker in row["output"].splitlines() for row in commands) == 1, name)
            item[name] = "pass"
        for evidence in (abi / "boot/serial.log", base / "openssh" / arch / "syscalls.tsv"):
            stamp = digest(evidence)
            require(stamp not in seen, "reused boot")
            seen.add(stamp)
        item["workloads"] = []
        for group, packages in GROUPS.items():
            record = summarize(base / group / arch, seen)
            require(record["arch"] == arch and record["image"] == sha and
                    set(record["versions"]) == set(packages), "mixed image, architecture or package set")
            if group == "node":
                require(record["node_mode"] == "jitless", "node mode")
            else:
                require(("nginx_static" in record) == nginx_static, "wrong static HTTP test selection")
                require(("nginx_aio" in record) == nginx_aio, "wrong AIO test selection")
            item["workloads"].append(record)
    return result


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", type=Path)
    parser.add_argument("--image", type=Path, required=True)
    parser.add_argument("--revision", required=True)
    parser.add_argument("--replay", action="store_true")
    parser.add_argument("--nginx-static", action="store_true",
                        help="require paced full, range and conditional HTTP responses before and after reboot")
    parser.add_argument("--nginx-aio", action="store_true",
                        help="also require file AIO in both nginx boots (requires --nginx-static)")
    args = parser.parse_args()
    if args.nginx_aio and not args.nginx_static:
        parser.error("--nginx-aio requires --nginx-static")
    require(re.fullmatch("[0-9a-f]{40}", args.revision), "full source revision required")
    if not args.replay:
        args.base.mkdir(parents=True, exist_ok=False)
        failures = []
        for arch in ARCHES:
            for group in (*GROUPS, "openssh", "abi"):
                try:
                    run(args.base, args.image, arch, group, args.nginx_static, args.nginx_aio)
                except subprocess.CalledProcessError:
                    failures.append((arch, group))
        require(not failures, f"failed runs {failures}")
    result = replay(args.base, args.image, args.revision, args.nginx_static, args.nginx_aio)
    if args.replay:
        print(json.dumps(result, indent=2))
    else:
        (args.base / "summary.json").write_text(json.dumps(result, indent=2) + "\n")
