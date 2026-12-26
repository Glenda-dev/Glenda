#!/usr/bin/env python3
"""Boot a disposable Alpine volume and cross-check routing dumps against musl, ioctl and procfs.

Example: python3 -B tests/apps/rtnetlink.py riscv64 --image IMAGE --output OUT --mirror tuna
Use --busybox-only for the offline subset. Repeat the same invocation with --replay to audit.
"""
import argparse
from hashlib import sha256
from ipaddress import IPv4Address, IPv4Interface
import json
import os
from pathlib import Path
import re
import subprocess as sp
import sys
import tempfile
from unittest.mock import patch

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools/alpine"))
from mirrors import MIRRORS, VARIABLE

if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=("aarch64", "riscv64", "x86_64", "loongarch64"))
    parser.add_argument("--image", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--mirror", choices=MIRRORS)
    parser.add_argument("--busybox-only", action="store_true")
    parser.add_argument("--replay", action="store_true")
    args = parser.parse_args()
    if args.mirror:
        os.environ[VARIABLE] = args.mirror

# The application command model selects the repository at import time.
import run
from app_summary import Replay, load, unique
from console import PLATFORMS, TARGET, check_fixture_fsck, clean, digest, require
from events import build

BUSYBOX = "/bin/busybox ip"
IPROUTE = "/sbin/ip"
PACKAGE = "iproute2-minimal"
MAC = "52:54:00:12:34:56"
ADDRESSES = {"lo": "127.0.0.1/8", "eth0": "10.0.2.15/24"}


def interfaces(output):
    rows = re.findall(r"^musl (\d+) (\w+) mtu (\d+) mac ([0-9a-f:]+)$", output, re.M)
    require(len(rows) == 2 and rows[0] == ("1", "lo", "65536", "00:00:00:00:00:00")
            and rows[1][:2] == ("2", "eth0") and int(rows[1][2]) >= 576 and rows[1][3] == MAC
            and output.splitlines().count("RTM_NEWROUTE rejected") == 1, "musl or ioctl mismatch")
    return {name: (int(index), int(mtu), mac) for index, name, mtu, mac in rows}


def check_links(output, reference, addresses):
    parts = re.split(r"^(\d+): ([^:]+): ", output, flags=re.M)
    require(len(parts) == 7 and {parts[2], parts[5]} == set(reference), "interface list")
    for i in (1, 4):
        index, name, block = parts[i:i+3]
        idx, mtu, mac = reference[name]
        kind = "loopback" if name == "lo" else "ether"
        require(int(index) == idx and re.search(rf"\bmtu {mtu}\b", block)
                and re.search(rf"\blink/{kind} {mac}\b", block)
                and re.search(r"^<[^>]*\bUP\b", block), "link identity")
        require(re.findall(r"^\s*inet (\S+)", block, re.M) == ([ADDRESSES[name]] if addresses else []),
                "interface address")


def ipv4(hexword):
    return str(IPv4Address(bytes.fromhex(hexword)[::-1]))


def routes(proc, default):
    lines = proc.strip().splitlines()
    require(lines and lines[0].split()[:3] == ["Iface", "Destination", "Gateway"], "route header")
    result = {}
    for line in lines[1:]:
        row = line.split()
        require(len(row) == 11 and row[0] == "eth0", "route interface")
        prefix = IPv4Interface(ipv4(row[1]) + "/" + ipv4(row[7])).network
        key = str(prefix) if prefix.prefixlen else "default"
        require(key not in result and int(row[3], 16) == (1 if prefix.prefixlen else 3), "route flags")
        result[key] = ipv4(row[2])
    expected = {str(IPv4Interface(ADDRESSES["eth0"]).network): "0.0.0.0"}
    if default:
        expected["default"] = "10.0.2.2"
    require(result == expected, "unexpected proc routes")
    return result


def check_routes(output, reference):
    found = {}
    for line in output.strip().splitlines():
        words = line.split()
        require(words and words[0] not in found and re.search(r"\bdev eth0\b", line), "route device")
        gateway = re.search(r"\bvia (\S+)", line)
        source = re.search(r"\bsrc (\S+)", line)
        require(not source or source[1] == ADDRESSES["eth0"].split("/")[0], "route source")
        found[words[0]] = gateway[1] if gateway else "0.0.0.0"
    require(found == reference, "route dump differs from proc")


def neighbors(proc):
    lines = proc.strip().splitlines()
    require(lines and lines[0].startswith("IP address") and len(lines) <= 2, "ARP table")
    if len(lines) == 1:
        return []
    row = lines[1].split()
    require(len(row) == 6 and row[1:3] == ["0x1", "0x2"] and row[4:] == ["*", "eth0"]
            and re.fullmatch(r"(?:[0-9a-f]{2}:){5}[0-9a-f]{2}", row[3]), "ARP record")
    return [(str(IPv4Address(row[0])), row[3])]


def check_neighbors(output, reference):
    rows = []
    for line in output.strip().splitlines():
        match = re.fullmatch(r"(\S+) dev eth0 lladdr (\S+)\s+(?:REACHABLE|STALE|PERMANENT)", line.strip())
        require(match, "neighbor record")
        rows.append(match.groups())
    require(rows == reference, "neighbor dump differs from ARP")


def exercise(g, offline, verify=False):
    report = dict(versions={}, install={})
    tools = [BUSYBOX]
    run.command(g, "uname -m", g.arch)
    run.command(g, "/usr/local/bin/probe net", "GLENDA:PROBE PASS net")
    if not offline:
        run.install(g, [PACKAGE], report)
        require(not report["install"] and set(report["versions"]) == {PACKAGE}, "iproute2 installation")
        run.command(g, "apk info -e " + PACKAGE)
        version = run.command(g, IPROUTE + " -V")
        require("iproute2-" + report["versions"][PACKAGE].split("-r")[0] in version, "iproute2 version")
        tools.append(IPROUTE)
    cfg = run.command(g, "/rtnetlink check")
    devices = run.command(g, "cat /proc/net/dev")
    if verify:
        ref = interfaces(cfg)
        require(re.findall(r"^\s*(\w+):", devices, re.M) == ["lo", "eth0"], "proc network devices")
        report["interfaces"] = {name: dict(index=i, mtu=m, mac=a, ipv4=ADDRESSES[name])
                                for name, (i, m, a) in ref.items()}
    for tool in tools:
        for verb in ("a", "link", "address"):
            output = run.command(g, f"{tool} {verb}")
            if verify:
                check_links(output, ref, verb != "link")
    for phase in ("initial", "remove", "restore"):
        if phase != "initial":
            run.command(g, "/rtnetlink " + phase)
        table = run.command(g, "cat /proc/net/route")
        arp = run.command(g, "cat /proc/net/arp")
        if verify:
            current = routes(table, phase != "remove")
            peers = neighbors(arp)
            report[phase] = dict(routes=current, neighbors=len(peers))
        for tool in tools:
            route = run.command(g, tool + " route")
            neigh = run.command(g, tool + " neigh")
            if verify:
                check_routes(route, current)
                check_neighbors(neigh, peers)
    run.command(g, "sync")
    return report


def boot(arch, image, folder, offline):
    folder.mkdir(parents=True, exist_ok=False)
    disk = folder / "root.ext4"
    binary = build(arch, folder, "rtnetlink")
    run.prepare_layer(arch, disk, None, {"/rtnetlink": binary})
    with run.Guest(arch, folder / "boot", disk, image=image) as g:
        exercise(g, offline)
        g.expect("/ # ")
        g.send("exit 0")
        g.finish(90)
    with (folder / "fsck.log").open("wb") as log:
        sp.run(["e2fsck", "-fn", disk], stdout=log, stderr=sp.STDOUT, check=True,
               env=dict(os.environ, LC_ALL="C"))


def replay(arch, image, folder, offline):
    disk = folder / "root.ext4"
    directory = folder / "boot"
    launch, result, inputs = (load(directory / name) for name in ("launch.json", "result.json", "input.json"))
    layer = load(folder / "root.ext4.json")
    raw = (directory / "serial.log").read_bytes()
    with tempfile.TemporaryDirectory() as tmp:
        binary = digest(build(arch, Path(tmp), "rtnetlink"))
    require(layer["arch"] == launch["arch"] == arch and launch["uefi"] == PLATFORMS[arch][1]
            and layer["source"] == digest(TARGET / "alpine" / arch / "system.ext4")
            and binary == digest(folder / "rtnetlink") == layer["files"]["/rtnetlink"]["sha256"]
            == sha256(run.inspect(disk, "/rtnetlink")).hexdigest()
            and layer["initial_sha256"] == launch["layer"] and result["returncode"] == 0
            and launch["image"] == digest(image / "glenda.img")
            and launch["manifest"] == digest(image / "boot.index")
            and digest(disk) == result["layer"] and result["serial"] == digest(directory / "serial.log")
            and clean(raw) == (directory / "console.log").read_bytes(), "boot identity")
    for name in ("root.ext4.fsck.log", "fsck.log"):
        check_fixture_fsck((folder / name).read_bytes(), arch)
    rows = [json.loads(line, object_pairs_hook=unique) for line in (directory / "commands.jsonl").read_bytes().splitlines()]
    g = Replay(arch, raw, inputs, rows, replay_index_retries=True)
    with patch.object(run, "command", g.command):
        report = exercise(g, offline, verify=True)
    require(g.pos == len(rows), "extra command")
    if not offline:
        db = run.inspect(disk, run.DB).decode()
        require(re.findall(r"^P:iproute2-minimal\nV:([^\n]+)\nA:([^\n]+)$", db, re.M)
                == [(report["versions"][PACKAGE], arch)], "installed package identity")
        report["ip_sha256"] = sha256(run.inspect(disk, IPROUTE)).hexdigest()
    return dict(status="pass", arch=arch, image=launch["image"], manifest=launch["manifest"],
                source=layer["source"], binary=binary, serial=result["serial"], final=result["layer"],
                fsck=0, busybox_only=offline, **report)


if __name__ == "__main__":
    os.umask(0o077)
    params = args.arch, args.image.resolve(strict=True), args.output.resolve(), args.busybox_only
    if not args.replay:
        boot(*params)
    result = replay(*params)
    path = args.output / "report.json"
    if args.replay:
        require(load(path) == result, "report mismatch")
    else:
        path.write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))
