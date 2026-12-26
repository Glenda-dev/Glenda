#!/usr/bin/env python3
"""Exercise Alpine applications with a real Glenda boot, reboot and offline disk checks."""
import argparse
from collections import Counter
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import struct
import subprocess as sp
import sys

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "alpine"))
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools/alpine"))
from mirrors import guest_repository
from console import Guest, TARGET, TRACE, digest, require
from network.disks import prepare_layer

IMAGE = TARGET / "image/glenda-alpine/release/universal"
WORK = TARGET / "apps-work"
REPO = guest_repository()
DB = "/lib/apk/db/installed"
APPS = ("jq", "bzip2", "sqlite", "curl", "git", "wget", "lua5.5")
# apk abbreviates long URLs to fit the terminal. Suppress that progress display
# on mirrors and check its complete repository record below.
APK = ("apk " if REPO == guest_repository("official") else "apk --no-progress ") + "--repositories-file /root/main.repo "
PAYLOAD = '[{"id":"a","qty":3},{"id":"b","qty":8}]'
DATA = "/root/orders.json"
SQL = "/root/orders.db"


def inspect(disk, name):
    return sp.check_output(["debugfs", "-R", "cat " + name, disk], stderr=sp.PIPE)


def versions(disk, arch):
    db = inspect(disk, DB)
    rows = re.findall(r"^P:([^\n]+)\nV:([^\n]+)\nA:([^\n]+)$", db.decode(), re.M)
    require(any(n == "apk-tools" for n, _, _ in rows), "invalid package database")
    result = {}
    for name, version, cpu in rows:
        if name in APPS:
            require(cpu == arch and name not in result, f"unexpected database row for {name}")
            result[name] = version
    return result


class ApplicationFailure(RuntimeError):
    """The shell returned a complete exit record but the operation failed."""

    def __init__(self, message, rc=None, output=""):
        super().__init__(message)
        self.rc = rc
        self.output = output


def command(g, text, expected=None, timeout=90, status=0):
    print(g.arch, g.directory.name, text, flush=True)
    g.expect("/ # ", 120)
    rc, out = g.command(text, timeout=timeout, status=None)
    with (g.directory / "commands.jsonl").open("a") as log:
        print(json.dumps(dict(command=text, exit=rc, output=out)), file=log)
    if status is not None and rc != status:
        raise ApplicationFailure(f"{text}: status {rc}, wanted {status}: {out[-500:]}", rc, out)
    if expected is not None and expected not in out.splitlines():
        raise ApplicationFailure(f"missing {expected!r}: {out[-500:]}")
    return out


def checksum(g, path):
    output = command(g, "sha256sum " + path)
    match = re.search(r"^([a-f0-9]{64})\s+" + re.escape(path) + "$", output, re.M)
    require(match, "missing digest of " + path)
    return match[1]


def apk_online(g, operation, report):
    # A dropped CDN connection can leave a partially installed transaction.
    # Retry only the same idempotent apk operation, never disable TLS or
    # signature verification. Keep each exit and require a final clean exit.
    installed = []
    for attempt in range(3):
        text = APK + operation
        try:
            output = command(g, text, timeout=360)
            return "\n".join([*installed, output])
        except ApplicationFailure as error:
            output = error.output
            if (attempt == 2 or "TLS: unspecified error" not in output
                    or re.search(r"signature|certificate|permission denied|no space", output, re.I)):
                raise
            report.setdefault("retries", []).append(dict(command=text, exit=error.rc))
            if operation.startswith("add "):
                installed.extend(re.findall(r"Installing [^ ]+ \([^)]+\)", output))


def require_index(output, arch):
    urls = re.findall(r"https?://[^\s\]]+", output)
    index = f"{REPO}/{arch}/APKINDEX.tar.gz"
    if REPO == guest_repository("official"):
        matched = index in urls
    else:
        matched = re.search(r"^v3[.]25[.]\S+ \[" + re.escape(REPO) + r"\]$", output, re.M)
    require(matched and set(urls) <= {REPO, index} and "distinct packages available" in output,
            "missing selected Alpine index")


def install(g, apps, report):
    if REPO != guest_repository("official"):
        report["repository"] = REPO
    command(g, f"echo {REPO} >/root/main.repo")
    update = apk_online(g, "update", report)
    require_index(update, g.arch)
    check = command(g, "apk verify /var/cache/apk/APKINDEX.*.tar.gz")
    index = re.findall(r"^(/var/cache/apk/APKINDEX\.[a-f0-9]+\.tar\.gz): OK$", check, re.M)
    require(len(index) == 1, "expected one signed main index")
    report["index"] = checksum(g, index[0])
    for app in apps:
        command(g, "apk info -e " + app, status=1)
        try:
            output = apk_online(g, "add " + app, report)
            version = re.search(r"Installing " + app + r" \(([^)]+)\)", output)
            require(version and "OK:" in output and "ERROR" not in output, "installation " + app)
            report["versions"][app] = version[1]
        except ApplicationFailure as error:
            report["install"][app] = str(error)
            print("FAIL", app, error, flush=True)
    command(g, "echo '" + PAYLOAD + "' >" + DATA)


def exercise(g, app, first, report):
    command(g, "apk info -e " + app)
    if app == "jq":
        command(g, "jq -er 'map(.qty)|add' " + DATA, "11")
        command(g, "jq -er 'max_by(.qty).id' " + DATA, "b")
    elif app == "bzip2":
        if first:
            command(g, "/usr/bin/bzip2 -c " + DATA + " >" + DATA + ".bz2")
        command(g, "/usr/bin/bzip2 -t " + DATA + ".bz2")
        command(g, "/usr/bin/bzip2 -dc " + DATA + ".bz2", PAYLOAD)
    elif app == "sqlite":
        if first:
            command(g, f'sqlite3 -batch -noheader -list {SQL} "create table orders(id primary key,qty integer);"')
            command(g, f'sqlite3 -batch -noheader -list {SQL} "begin;insert into orders values(1,3),(2,8);commit;"')
            command(g, f'sqlite3 -batch -noheader -list {SQL} "begin;delete from orders;rollback;"')
        command(g, f'sqlite3 -batch -noheader -list {SQL} "select count(*),sum(qty) from orders;"', "2|11")
        command(g, f'sqlite3 -batch -noheader -list {SQL} "pragma integrity_check;"', "ok")
    elif app == "lua5.5":
        command(g, """lua5.5 -e 'local n=0;for x in io.open("/root/orders.json"):read("a"):gmatch("%d+") do n=n+x end;print(n)'""", "11")
    elif app in ("wget", "curl"):
        path = f"/root/{app}.tar.gz"
        fetch = "curl -fsS --max-time 90 -o" if app == "curl" else "/usr/bin/wget -nv -T 30 -t 3 -O"
        command(g, f"{fetch} {path} {REPO}/{g.arch}/APKINDEX.tar.gz", timeout=120)
        if checksum(g, path) != report["index"]:
            raise ApplicationFailure("download differs from apk verified index")
    elif app == "git":
        if first:
            command(g, "git init -q /root/history")
            command(g, "cp " + DATA + " /root/history/")
            command(g, "git -C /root/history add orders.json")
            command(g, "git -C /root/history -c user.name=Trial -c user.email=a@example.org commit -qm orders")
        command(g, "git -C /root/history show HEAD:orders.json", PAYLOAD)
        command(g, "git -C /root/history fsck --full")


def boot(arch, root, disk, apps, report, first):
    directory = root / ("install" if first else "reboot")
    phase = report[directory.name] = {}
    with Guest(arch, directory, disk, image=IMAGE) as g:
        command(g, "uname -m", arch)
        command(g, "cat /etc/alpine-release", "3.25.1")
        require("GLENDA:PROBE PASS net" in command(g, "/usr/local/bin/probe net"), "network")
        if first:
            install(g, apps, report)
        command(g, "cat " + DATA, PAYLOAD)
        for app in report["versions"]:
            try:
                exercise(g, app, first, report)
                phase[app] = "pass"
            except ApplicationFailure as error:
                phase[app] = str(error)
                print("FAIL", app, error, flush=True)
        db = checksum(g, DB)
        command(g, "sync")
        g.expect("/ # ")
        g.send("exit 0")
        g.finish(90)
        require(b"GLENDA:FLUSH status=0" in g.serial and b"GLENDA:FAIL" not in g.serial
                and b"GLENDA:DENIED" not in g.serial, "missing flush, denied call or guest failure")
    launch = json.loads((directory / "launch.json").read_text())
    require(launch["image"] == report["image"] and launch["layer"] == report.get(
        "install_disk", report["initial"]), "wrong boot disk or write layer")
    fsck = sp.run(["e2fsck", "-fn", disk], stdout=sp.PIPE, stderr=sp.STDOUT)
    (directory / "fsck.log").write_bytes(fsck.stdout)
    fsck.check_returncode()
    require(versions(disk, arch) == report["versions"], "installed app records")
    hashes = {}
    for app in report["versions"]:
        path = "/usr/bin/" + ("sqlite3" if app == "sqlite" else app)
        binary = inspect(disk, path)
        require(binary.startswith(b"\x7fELF\x02\x01") and
                struct.unpack_from("<H", binary, 18)[0] == {"aarch64": 183, "riscv64": 243, "x86_64": 62, "loongarch64": 258}[arch] and
                f"/lib/ld-musl-{arch}.so.1".encode() in binary, "unexpected dynamic ELF " + path)
        hashes[path] = sha256(binary).hexdigest()
    require(report.setdefault("elf", hashes) == hashes, "installed ELF changed")
    require(sha256(inspect(disk, DB)).hexdigest() == db, "guest/disk package database mismatch")
    require(inspect(disk, DATA) == (PAYLOAD + "\n").encode(), "persisted payload")
    require(db == report.setdefault("database", db), "package database changed")
    report[directory.name + "_disk"] = digest(disk)


def run(arch, root, apps):
    disk = root / "root.ext4"
    root.mkdir(parents=True, exist_ok=False)
    report = dict(arch=arch, image=digest(IMAGE / "glenda.img"), versions={}, status="fail", enosys={})
    try:
        inputs = prepare_layer(arch, disk, None)
        report.update(initial=inputs["initial_sha256"], source=inputs["source"])
        require(not versions(disk, arch), "unexpected application in base volume")
        for first in (True, False):
            boot(arch, root, disk, apps, report, first)
        require(all(report[phase].get(app) == "pass" for app in apps for phase in ("install", "reboot")),
                "application errors")
        report["status"] = "pass"
    except Exception as error:
        report["error"] = str(error)
        print(arch, error, flush=True)
    finally:
        for log in root.glob("*/serial.log"):
            missing = Counter(int(e[2]) for e in TRACE.finditer(log.read_bytes())
                              if int(e[2]) < 1000 and int(e[5], 16) == 2**64 - 38)
            report["enosys"][log.parent.name] = dict(missing)
        (root / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    return report["status"] == "pass"


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("label", type=lambda x: x if re.fullmatch("[a-z0-9-]+", x) else parser.error("label"))
    parser.add_argument("--image", type=Path, default=IMAGE)
    parser.add_argument("--arch", nargs="+", choices=("aarch64", "riscv64", "x86_64", "loongarch64"), default=["aarch64", "riscv64"])
    parser.add_argument("--apps", nargs="+", choices=APPS, default=APPS)
    args = parser.parse_args()
    IMAGE = args.image.resolve()
    sys.exit(not all([run(a, WORK / args.label / a, args.apps) for a in args.arch]))
