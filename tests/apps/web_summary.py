#!/usr/bin/env python3
"""Export only checked web workload evidence from private run directories."""
import json
from pathlib import Path
import re
import sys

from run import TRACE, digest, require
from console import PLATFORMS, check_fixture_fsck, clean, command_interval


def static_evidence(arch, inputs, raw):
    from nginx_static import SIZE, PART
    command = 'sh /root/nginx_static.sh'
    text, result = command_interval(inputs, raw, command)
    lines = text[:result.start()].splitlines()
    require(result[1] == '0' and lines.count('nginx-static-responses-ok') == 1 and
            lines.count('nginx-static-ok') == 1, 'missing static HTTP results')
    i, = [i for i, row in enumerate(inputs) if row['data'].startswith(command + ';')]
    start = inputs[i]['offset']
    end = inputs[i+1]['offset'] if i+1 < len(inputs) else len(raw)
    nr = 40 if arch == 'x86_64' else 71
    # BusyBox cat can also call sendfile to stdout when printing the error log.
    sent = [int(m[5], 16) for m in TRACE.finditer(raw, start, end)
            if int(m[2]) == nr and int(m[3], 16) > 2]
    positive = [n for n in sent if 0 < n < 2**63]
    require(len(positive) >= 2 and sum(positive) == SIZE + PART, 'sendfile byte count')
    require(all(0 < n < 2**63 or n == 2**64 - 11 for n in sent), 'unexpected sendfile result')
    return dict(sendfile_bytes=sum(positive), sendfile_calls=len(positive), eagain=sent.count(2**64 - 11))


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
        result = json.loads((folder / "result.json").read_text())
        require(boot["arch"] == arch and boot["image"] == data["image"]
                and boot["uefi"] == PLATFORMS[arch][1], "boot")
        if phase == "reboot":
            require(boot["layer"] == data["post_install"], "reboot layer")
        require(data[phase + "_fsck"] == 0, "fsck")
        check_fixture_fsck((folder / "fsck.log").read_bytes(), arch)
        calls = [json.loads(s) for s in (folder / "commands.jsonl").read_text().splitlines()]
        expected = {
            "python3": "python3 -Bu /root/web.py " + ("create" if phase == "install" else "read"),
            "nginx": "sh /root/nginx.sh",
            "nodejs": "node " + ("--jitless " if data.get("node_mode") == "jitless" else "") + "/root/web.js",
        }
        inputs = json.loads((folder / "input.json").read_text())
        raw = (folder / "serial.log").read_bytes()
        session = digest(folder / "serial.log")
        require(result["serial"] == session and result["returncode"] == 0
                and result["layer"] == data["post_" + phase]
                and clean(raw) == (folder / "console.log").read_bytes(), "wrong boot result")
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
        static_run = any(row['data'].startswith('sh /root/nginx_static.sh;') for row in inputs)
        require(static_run == ('nginx_static' in data), 'static workload mismatch')
        if static_run:
            proof = static_evidence(arch, inputs, raw)
            require(set(data['versions']) == {'nginx', 'python3'} and
                    data[phase + '_tests']['nginx_static'] == 'pass' and
                    sum(c['command'] == 'sh /root/nginx_static.sh' and c['exit'] == 0
                        and 'nginx-static-ok' in c['output'].splitlines() for c in calls) == 1 and
                    data['nginx_static'][phase] == proof, 'static evidence mismatch')
            summary.setdefault('nginx_static', {})[phase] = proof
        enosys = data[phase + "_enosys"]
        require(b"GLENDA:FLUSH status=0" in raw and raw.count(b"GLENDA:ENVIRONMENT_REAPED") == 1
                and not re.search(rb"GLENDA:(?:FAIL|DENIED|BLOCK_ERROR|STOP_FAILED|FLUSH(?! status=0\s))",
                                  raw), "shutdown")
        require(enosys == sorted({int(e[2]) for e in TRACE.finditer(raw)
                                  if int(e[2]) < 1000 and int(e[5], 16) == 2**64 - 38}), "enosys")
        summary[phase] = dict(workload="pass", fsck=0, enosys=enosys)
    summary["report_sha256"] = digest(path)
    return summary


if __name__ == "__main__":
    require(len(sys.argv) > 1, "supply private run directories")
    used = set()
    print(json.dumps([summarize(Path(arg), used) for arg in sys.argv[1:]], indent=2))
