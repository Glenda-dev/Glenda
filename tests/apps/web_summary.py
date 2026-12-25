#!/usr/bin/env python3
"""Export only checked web workload evidence from private run directories."""
import json
from pathlib import Path
import re
import sys

from run import TRACE, digest, require
from console import command_interval


def summarize(directory, seen=None):
    path = directory / "report.json"
    data = json.loads(path.read_text())
    require(data["status"] == "pass" and not data["install"] and data["versions"], "incomplete run")
    arch = data["arch"]
    require(arch in ("aarch64", "riscv64", "x86_64"), "arch")
    for package, version in data["versions"].items():
        require(package in ("nginx", "python3", "nodejs") and re.fullmatch(r"[a-z0-9._-]+", version),
                "package")
    for key in ("image", "source", "index"):
        require(re.fullmatch("[a-f0-9]{64}", data[key]), "digest")
    summary = {k: data[k] for k in ("arch", "versions", "image", "source", "index")}
    if "nodejs" in data["versions"]:
        require(data["node_mode"] in ("default", "jitless"), "node mode")
        summary["node_mode"] = data["node_mode"]
    seen = set() if seen is None else seen
    for phase in ("install", "reboot"):
        folder = directory / phase
        boot = json.loads((folder / "launch.json").read_text())
        require(boot["arch"] == arch and boot["image"] == data["image"], "boot")
        if phase == "reboot":
            require(boot["layer"] == data["post_install"], "reboot layer")
        require(data[phase + "_fsck"] == 0 and (folder / "fsck.log").stat().st_size, "fsck")
        calls = [json.loads(s) for s in (folder / "commands.jsonl").read_text().splitlines()]
        expected = {
            "python3": "python3 -Bu /root/web.py " + ("create" if phase == "install" else "read"),
            "nginx": "sh /root/nginx.sh",
            "nodejs": "node " + ("--jitless " if data.get("node_mode") == "jitless" else "") + "/root/web.js",
        }
        inputs = json.loads((folder / "input.json").read_text())
        raw = (folder / "serial.log").read_bytes()
        session = digest(folder / "serial.log")
        require(session not in seen, "repeated boot evidence")
        seen.add(session)
        for package in data["versions"]:
            text, exit_record = command_interval(inputs, raw, expected[package])
            marker = {"python3": "python-http-sqlite-ok", "nginx": "nginx-http-ok", "nodejs": "node-http-ok"}[package]
            require(exit_record[1] == "0" and text[:exit_record.start()].splitlines().count(marker) == 1,
                    "missing serial workload result")
            require(data[phase + "_tests"][package] == "pass" and
                    any(c["command"] == expected[package] and c["exit"] == 0
                        and marker in c["output"].splitlines() for c in calls), "workload")
        enosys = data[phase + "_enosys"]
        require(b"GLENDA:FLUSH status=0" in raw and b"GLENDA:ENVIRONMENT_REAPED" in raw, "shutdown")
        require(enosys == sorted({int(e[2]) for e in TRACE.finditer(raw)
                                  if int(e[2]) < 1000 and int(e[5], 16) == 2**64 - 38}), "enosys")
        summary[phase] = dict(workload="pass", fsck=0, enosys=enosys)
    summary["report_sha256"] = digest(path)
    return summary


if __name__ == "__main__":
    require(len(sys.argv) > 1, "supply private run directories")
    used = set()
    print(json.dumps([summarize(Path(arg), used) for arg in sys.argv[1:]], indent=2))
