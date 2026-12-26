#!/usr/bin/env python3
"""N1 controlled resolver and signed Alpine repository acceptance on real Glenda."""

import argparse
from collections import Counter
import hashlib
import json
import os
from pathlib import Path
import re
import socket
import subprocess
import sys

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
sys.path.insert(0, str(HERE.parents[2] / "tools/alpine"))
from console import Guest, IMAGE, TARGET, TRACE, digest, require
from network.disks import prepare_layer
from network.faults import DB, FILES, command, database, finish
from volumes import Volume, new_directory
from wire.observe import frames, number

VERSIONS = {"libmagic": "5.48-r0", "file": "5.48-r0"}
CASES = ("install", "wrong", "bad-index", "bad-package")
ADDRESS = "198.51.100.53"


def read(path):
    return json.loads(path.read_text())


def inspect(disk, request):
    return subprocess.check_output(["debugfs", "-R", request, disk], stderr=subprocess.PIPE)


def dbcheck(disk, arch, installed, expected=None):
    raw = inspect(disk, "cat " + DB)
    sha = hashlib.sha256(raw).hexdigest()
    require(raw and (expected is None or sha == expected), "guest and disk databases disagree")
    rows = re.findall(r"^P:([^\n]+)\nV:([^\n]+)\nA:([^\n]+)$", raw.decode(), re.M)
    require(any(name == "busybox" for name, _, _ in rows), "invalid installed database")
    found = [(name, version, cpu) for name, version, cpu in rows if name in VERSIONS]
    want = [(name, version, arch) for name, version in VERSIONS.items()] if installed else []
    require(sorted(found) == sorted(want), f"unexpected package records {found}")
    return sha


def installed_files(guest, arch):
    for pkg in VERSIONS:
        command(guest, "apk info -e " + pkg)
    _, version = command(guest, "file --version")
    require(re.search(r"^file-5\.48$", version, re.M), "incorrect file tool version")
    _, output = command(guest, "file /bin/busybox")
    line = re.search(r"^/bin/busybox: ELF 64-bit LSB .*", output, re.M)
    require(line and f"interpreter /lib/ld-musl-{arch}.so.1" in line[0], "ELF identification")
    _, output = command(guest, "sha256sum " + " ".join(FILES))
    sums = {p: h for h, p in re.findall(r"^([a-f0-9]{64})\s+(/\S+)$", output, re.M)}
    require(set(sums) == set(FILES), "missing binary or magic database")
    return dict(database=database(guest), files=sums, versions=VERSIONS, identification=line[0])


def install(guest):
    _, net = command(guest, "/usr/local/bin/probe net")
    for marker in ("interface=eth0 address=10.0.2.15 mtu=1500 gateway-route=10.0.2.2",
                   "loopback=udp duplex=1", "loopback=tcp duplex=1 eof=1", "PASS net"):
        require("GLENDA:PROBE " + marker in net, "missing " + marker)
    _, dns = command(guest, "/usr/local/bin/probe dns")
    require("GLENDA:PROBE PASS dns" in dns, "resolver probe")
    _, route = command(guest, "cat /proc/net/route")
    require(re.search(r"^eth0\s+00000000\s+0202000A\s+0003\s", route, re.M), "gateway route")
    _, arp = command(guest, "cat /proc/net/arp")
    require(re.search(r"^10\.0\.2\.2\s+0x1\s+0x2\s+[0-9a-f:]+\s+\*\s+eth0$", arp, re.M),
            "gateway neighbor")
    _, update = command(guest, "apk update", timeout=180)
    require("https://mirror.n1.test:18443/main" in update and "distinct packages available" in update,
            "missing authenticated update")
    status, add = command(guest, "apk add file", timeout=180)
    for name, version in VERSIONS.items():
        require(f"Installing {name} ({version})" in add, f"missing installation of {name}")
    return status


def reject(guest, case):
    prefix = f"apk --no-cache --repositories-file /etc/apk/repositories.{case} "
    if case == "bad-package":
        command(guest, prefix + "fetch -o /tmp file")
        path = "/tmp/file-5.48-r0.apk"
        _, verify = command(guest, "apk verify " + path, 1)
        require("BAD signature" in verify, "missing package verification failure")
        _, output = command(guest, "apk --no-cache --repositories-file /dev/null add " + path, 99)
    else:
        _, output = command(guest, prefix + "update", 1 if case == "wrong" else 99)
    reason = "TLS: server hostname mismatch" if case == "wrong" else "BAD signature"
    require(reason in output, "unexpected rejection reason")
    for pkg in VERSIONS:
        command(guest, "apk info -e " + pkg, 1)
    for path in FILES:
        command(guest, "test -e " + path, 1)
    return dict(reason=reason, database=database(guest))


def boot(arch, case, folder, disk, image, mirror, before, restart=False):
    apk_status = None
    with Guest(arch, folder, disk, image, mirror, capture=True) as guest:
        _, pid = command(guest, "echo $$")
        require(re.search(r"^1$", pid, re.M), "shell is not PID 1")
        if not restart:
            require(database(guest) == before, "unexpected initial database")
            for pkg in VERSIONS:
                command(guest, "apk info -e " + pkg, 1)
        if case == "install":
            if not restart:
                apk_status = install(guest)
            state = installed_files(guest, arch)
            require(state["database"] != before, "database did not change")
        else:
            state = reject(guest, case)
            require(state["database"] == before, "negative trial changed database")
        finish(guest)
    with (folder / "fsck.log").open("wb") as log:
        subprocess.run(["e2fsck", "-fn", disk], check=True, stdout=log, stderr=subprocess.STDOUT)
    dbcheck(disk, arch, case == "install", state["database"])
    return state, apk_status


def trial(arch, case, directory, image, offline, report):
    new_directory(directory)
    mirror = directory / "mirror"
    subprocess.run([sys.executable, HERE / "fixture.py", "prepare", arch, mirror,
                    *(["--offline"] if offline else [])], check=True)
    disk = directory / "trial.ext4"
    trace = directory / "glenda.trace"
    trace.write_bytes(b"all\n")
    trace.chmod(0o644)
    layer = prepare_layer(arch, disk, mirror, {"/etc/glenda.trace": trace})
    with Volume(directory, arch, disk, layer) as volume:
        require(layer["source"] == report["source"], "source changed between trials")
        evidence = exercise(arch, case, directory, image, disk, mirror, layer)
        audit(arch, case, directory, evidence, report["image"], report["manifest"])
        require(digest(image / "glenda.img") == report["image"] and
                digest(image / "boot.index") == report["manifest"], "boot media changed")
        if case == "install":
            evidence["publication"] = volume.publish(evidence, report["image"], report["manifest"])
        else:
            evidence["publication"] = volume.reject()
        return evidence


def exercise(arch, case, directory, image, disk, mirror, layer):
    before = dbcheck(disk, arch, False)
    cache = inspect(disk, "ls -p /var/cache/apk").decode().splitlines()
    require([s.split("/")[5] for s in cache if s] == [".", ".."], "nonempty apk cache")
    state, apk_status = boot(arch, case, directory / "first", disk, image, mirror, before)
    if case == "install":
        again, _ = boot(arch, case, directory / "restart", disk, image, mirror, before, True)
        require(again == state, "package state changed on reboot")
        return dict(before=before, state=state, restart=again, layer=layer, apk_status=apk_status)
    return dict(before=before, state=state, layer=layer)


def wire(path, case, restart):
    counts = Counter()
    addresses = [socket.inet_aton(ip) for ip in ("10.0.2.15", ADDRESS)]
    for _, frame in frames(path):
        if frame[12:14] != b"\x08\x00":
            continue
        ip = frame[14:]
        require(len(ip) >= 20 and ip[0] >> 4 == 4, "bad IPv4 header")
        if ip[9] not in (6, 17):
            continue
        tx = ip[12:16] == addresses[0]
        require(ip[12:20] == b"".join(addresses if tx else reversed(addresses)),
                "traffic outside controlled N1 endpoint")
        payload = ip[4*(ip[0] & 15):number(ip, 2)]
        port = number(payload, 2 if tx else 0)
        service = {(17, 53): "udp_dns", (6, 53): "tcp_dns", (6, 18443): "tls"}.get((ip[9], port))
        require(service, f"unexpected transport {ip[9]} port {port}")
        header = 8 if ip[9] == 17 else 4*(payload[12] >> 4)
        require(header <= len(payload), "truncated packet")
        counts[service + ("_tx" if tx else "_rx")] += len(payload)-header
    if restart:
        require(not counts, "reboot verification depended on network")
    else:
        services = ["udp_dns", "tls"] + (["tcp_dns"] if case == "install" else [])
        require(all(counts[s + d] for s in services for d in ("_tx", "_rx")), "missing duplex traffic")
    return dict(payload_bytes=dict(counts), sha256=digest(path))


def observe(arch, case, mirror):
    manifest = read(mirror / "manifest.json")
    path = mirror / "events.jsonl"
    events = [json.loads(line) for line in path.read_text().splitlines()]
    if case == "install":
        require([e["kind"] for e in events[-2:]] == ["start", "stop"] and events[-1]["code"] == 0,
                "unexpected mirror access on reboot")
        events = events[:-2]
    require(events[0]["kind"] == "start" and events[-1].get("code") == 0 and
            all(e["kind"] not in ("start", "stop") for e in events[1:-1]), "fixture lifecycle")
    hostname = ("wrong" if case == "wrong" else "mirror") + ".n1.test"
    dns = [e for e in events if e["kind"] == "dns" and e["rr"] == 1]
    require(any(e["name"] == hostname and e.get("address") == ADDRESS for e in dns), "DNS endpoint")
    require({e["name"] for e in events if e["kind"] == "sni"} == {hostname}, "TLS hostname")
    if case == "install":
        actions = {(e["name"], e["transport"], e["result"]) for e in dns}
        for name, protocol, result in (("fallback", "udp", "truncated"), ("fallback", "tcp", "miss"),
                                       ("missing", "udp", "nxdomain"), ("timeout", "udp", "timeout")):
            require((name + ".n1.test", protocol, result) in actions, "resolver " + result)
        cache = [e for e in dns if e["name"] == "cache.n1.test"]
        require([(e["result"], e["address"]) for e in cache] ==
                [("miss", "192.0.2.1"), ("hit", "192.0.2.1"), ("expired", "192.0.2.2")]
                and cache[1]["ns"] < cache[0]["ns"] + 2_000_000_000 <= cache[2]["ns"],
                "controlled resolver TTL behavior")
    expected = {}
    if case == "install":
        expected = {f"/main/{arch}/{name}": sha for name, sha in manifest["packages"].items()}
    elif case in ("bad-index", "bad-package"):
        index = "APKINDEX.tar.gz"
        name = index if case == "bad-index" else "file-5.48-r0.apk"
        expected[f"/{case}/{arch}/{index}"] = manifest["packages"][index]
        damaged = digest(mirror / "bad" / name)
        require(damaged != manifest["packages"][name], "negative input unchanged")
        expected[f"/{case}/{arch}/{name}"] = damaged
    gets = [e for e in events if e["kind"] == "https"]
    require({e["path"] for e in gets} == set(expected), "unexpected mirror requests")
    for e in gets:
        require(e["status"] == 200 and e["method"] == "GET" and e["tls"] in ("TLSv1.2", "TLSv1.3")
                and e["sha256"] == expected[e["path"]], "wrong mirror response")
    return dict(events_sha256=digest(path), origin=manifest["origin"], sni=hostname,
                ca_sha256=manifest["local_ca_sha256"], dns=dns, responses=gets)


def audit(arch, case, directory, evidence, image, manifest):
    evidence["fixture"] = observe(arch, case, directory / "mirror")
    layer = evidence["layer"]
    require(layer["files"]["/etc/glenda.trace"] ==
            dict(sha256=hashlib.sha256(b"all\n").hexdigest(), mode="0644", uid=0, gid=0),
            "incorrect trace settings")
    expected = layer["initial_sha256"]
    evidence["boots"] = {}
    for name in (("first", "restart") if case == "install" else ("first",)):
        folder = directory / name
        launch, result = read(folder / "launch.json"), read(folder / "result.json")
        require(launch["image"] == image and launch["manifest"] == manifest
                and launch["arch"] == arch and launch["layer"] == expected,
                "boot input identity changed")
        expected = result["layer"]
        require(result["serial"] == digest(folder / "serial.log") and result["returncode"] == 0,
                "incomplete boot")
        console = (folder / "console.log").read_text()
        require("GLENDA:JOURNAL status=0" in console and "GLENDA:MOUNT root=2" in console
                and "GLENDA:FLUSH status=0" in console and "GLENDA:ENVIRONMENT_REAPED" in console,
                "guest mount, flush or shutdown failed")
        calls = Counter(m[2].decode() for m in TRACE.finditer((folder / "serial.log").read_bytes()))
        io, net = (("59", "0", "1"), ("41", "42")) if arch == "x86_64" else (
            ("221", "63", "64"), ("198", "203"))
        require(all(calls[n] for n in io) and (name == "restart" or all(calls[n] for n in net)),
                "missing syscall trace")
        capture = wire(folder / "wire.pcap", case, name == "restart")
        if name == "first":
            require(capture["payload_bytes"]["tls_rx"] >=
                    sum(e["size"] for e in evidence["fixture"]["responses"]), "short TLS capture")
        evidence["boots"][name] = dict(result=result, input_layer=launch["layer"], wire=capture,
                                      syscall_counts=dict(calls), fsck=digest(folder / "fsck.log"))
    require(digest(directory / "trial.ext4") == expected, "final disk changed")
    return evidence


def check(arch, directory, image=IMAGE, offline=True):
    """Exercise four isolated trial layers and return the complete N1 evidence."""
    require("GLENDA_N1_INTERRUPT" not in os.environ, "unexpected interruption requested")
    directory, image = Path(directory).absolute(), Path(image).absolute()
    new_directory(directory)
    source = TARGET / "alpine" / arch / "system.ext4"
    report = dict(arch=arch, source=digest(source), image=digest(image / "glenda.img"),
                  manifest=digest(image / "boot.index"), cases={})
    for case in CASES:
        folder = directory / case
        report["cases"][case] = trial(arch, case, folder, image, offline, report)
    require(digest(source) == report["source"], "sealed Alpine source changed")
    report["status"] = "pass"
    pending = directory / "n1.json.tmp"
    pending.write_text(json.dumps(report, indent=2) + "\n")
    pending.rename(directory / "n1.json")
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=("riscv64", "aarch64", "x86_64", "loongarch64"))
    parser.add_argument("directory", type=Path)
    parser.add_argument("--image", type=Path, default=IMAGE)
    parser.add_argument("--offline", action="store_true")
    args = parser.parse_args()
    check(args.arch, args.directory, args.image, args.offline)
    print(args.directory / "n1.json")
