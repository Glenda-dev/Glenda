#!/usr/bin/env python3
"""Verify OpenSSH privilege separation for each independent Glenda login."""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess as sp
import sys
import tempfile

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools/selfhost"))
import ssh
from console import TRACE, Guest, digest, require

SSHD = """Port 2222
AddressFamily inet
ListenAddress 10.0.2.15
HostKey /run/trial
PasswordAuthentication no
KbdInteractiveAuthentication no
PermitRootLogin prohibit-password
AuthenticationMethods publickey
DisableForwarding yes
PidFile /run/trial.pid
"""
KINDS = ("upload", "download", "merged-log", "pty")
ARCHES = ("aarch64", "riscv64", "x86_64")


def write(path, obj):
    path.write_text(json.dumps(obj, indent=2) + "\n")


def security_events(arch, raw):
    """Keep only the syscall fields needed to verify privilege separation."""
    root, prctl, send, recv = (161, 157, 46, 47) if arch == "x86_64" else (51, 167, 211, 212)
    rows = []
    for event in TRACE.finditer(raw):
        slot, op = int(event[1]), int(event[2])
        first, second, result = (int(event[k], 16) for k in (3, 4, 5))
        if op == root:
            name = "chroot"
        elif op == prctl and (first, second) == (38, 1):
            name = "PR_SET_NO_NEW_PRIVS"
        elif op == prctl and (first, second) == (22, 2):
            name = "PR_SET_SECCOMP_FILTER"
        elif op in (send, recv):
            name = "sendmsg" if op == send else "recvmsg"
        else:
            continue
        rows.append(dict(offset=event.start(), slot=slot, op=op, name=name,
                         result=result - 2**64 if result >= 2**63 else result))
    return rows


def check_events(rows, pty):
    guards = [e for e in rows if e["name"] not in ("sendmsg", "recvmsg")]
    require([e["name"] for e in guards] == ["chroot", "PR_SET_NO_NEW_PRIVS", "PR_SET_SECCOMP_FILTER"]
            and all(e["result"] == 0 and e["slot"] == guards[0]["slot"] for e in guards),
            "missing or unsuccessful privilege separation")
    if pty:
        for name in ("sendmsg", "recvmsg"):
            require(sum(e["name"] == name and e["result"] == 1 for e in rows) >= 2,
                    "missing PTY descriptor transfers")


class Connections:
    def __init__(self, client, guest, directory, report):
        self.client, self.guest, self.directory = client, guest, directory
        self.connections = report["connections"] = []
        self.custom_auth = "custom_auth_sha256" in report

    def run(self, command, data=b"", **options):
        g = self.guest
        kind = KINDS[len(self.connections)]
        pty = kind == "pty"
        if pty:
            require(command == ["-tt"], "expected a forced PTY")
            data = b"tty\n" + data
        # A serial command before and after the SSH client brackets one
        # connection, including bytes still pending when ssh exits.
        g.expect("/ # ")
        g.command(":")
        start = g.pos
        result = self.client.run(command, data=data, **options)
        g.expect("/ # ")
        g.command(":")
        raw = bytes(g.serial[start:g.pos])
        rows = security_events(g.arch, raw)
        write(self.directory / (kind + ".json"), rows)
        record = dict(kind=kind, exit=result.returncode, start=start, end=g.pos, events=rows)
        if self.custom_auth:
            matches = list(AUTH_EXEC.finditer(raw))
            require(len(matches) == 1, "missing custom sshd-auth execution")
            record["auth_exec"] = start + matches[0].start()
        self.connections.append(record)
        check_events(rows, pty)
        if pty:
            device = re.search(rb"^/dev/pts/[0-9]+$", result.stdout.replace(b"\r", b""), re.M)
            require(device, "missing guest PTY device")
            record["device"] = device[0].decode()
            record["terminal_value"] = 42 if b"terminal-42" in result.stdout else None
        return result


AUTH_PATH = "/opt/openssh/sshd-auth"
AUTH_EXEC = re.compile(rb"GLENDA:IMAGE slot=\d+ pid=\d+ kind=0 path=" + re.escape(AUTH_PATH.encode()) + rb" ")
AUTH_VERSION = "10.6_p2-r0"
AUTH_STOCK_SHA = "e996689bfdfe3f5c78110d66b6172177045ca298ea4570c57808a9fad5498c38"
AUTH_CONFIG = SSHD + f"SshdAuthPath {AUTH_PATH}\n"


def auth_check(sha):
    require(re.fullmatch("[0-9a-f]{64}", sha) and sha != AUTH_STOCK_SHA, "invalid custom sshd-auth digest")
    return f"sha256sum /usr/lib/ssh/sshd-auth {AUTH_PATH}", [
        f"{AUTH_STOCK_SHA}  /usr/lib/ssh/sshd-auth", f"{sha}  {AUTH_PATH}"]


def session(arch, image, work, output, report, forward, auth=None):
    disk = work / "root.ext4"
    trace = work / "trace"
    trace.write_text("all\n")
    config = work / "sshd_config"
    files = {"/etc/glenda.trace": trace, "/root/trial.conf": config}
    if auth:
        path, pin = auth
        require(arch == "loongarch64" and digest(Path(path)) == pin, "unexpected sshd-auth")
        auth_check(pin)
        files[AUTH_PATH] = Path(path)
        report["custom_auth_sha256"] = pin
    config.write_text(AUTH_CONFIG if auth else SSHD)
    layer = ssh.prepare_layer(arch, disk, None, files)
    report.update(source=layer["source"], config=digest(config), bind="127.0.0.1", port=forward.port)

    def launch(arch, image, disk, directory):
        return forward.forward(ssh.firmware(arch, image / "glenda.img", directory, 1) + ssh.devices(arch, disk))

    boot = work / "boot"
    try:
        with Guest(arch, boot, disk, image=image, cmd_builder=launch) as g:
            launch_info = json.loads((boot / "launch.json").read_text())
            require(launch_info["layer"] == layer["initial_sha256"] and launch_info["image"] == report["image"],
                    "boot identity mismatch")
            require("GLENDA:PROBE PASS net" in ssh.command(g, "/usr/local/bin/probe net"), "network")
            ssh.command(g, f"echo {ssh.REPO} >/root/main.repo")
            if ssh.REPO != ssh.guest_repository("official"):
                report["repository"] = ssh.REPO
            ssh.require_index(ssh.apk_online(g, "update", report), g.arch)
            ssh.command(g, "apk verify /var/cache/apk/APKINDEX.*.tar.gz")
            installed = ssh.apk_online(g, "add openssh-server openssh-keygen", report)
            version = re.search(r"Installing openssh-server \(([^)]+)\)", installed)
            require(version and "OK:" in installed and "ERROR" not in installed, "OpenSSH apk install")
            report.update(version=version[1])
            if auth:
                require(version[1] == AUTH_VERSION, "wrong OpenSSH version for custom sshd-auth")
                cmd, expected = auth_check(pin)
                out = ssh.command(g, cmd).splitlines()
                require(all(out.count(line) == 1 for line in expected), "sshd-auth digest or selection")
            with forward.connect(g, server="openssh") as client:
                ssh.exercise(Connections(client, g, output, report), arch, report)
            ssh.command(g, "test ! -e /root/.ssh && test ! -e /run/trial && rm -f /root/proof && sync")
            report["authorization_removed"] = True
            g.expect("/ # ")
            g.send("exit 0")
            g.finish(90)
            require(b"GLENDA:FLUSH status=0" in g.serial and b"GLENDA:FAIL" not in g.serial
                    and b"GLENDA:DENIED" not in g.serial, "dirty shutdown")
    finally:
        # The raw console and user input stay inside the disposable directory.
        for name in ("launch.json", "commands.jsonl", "result.json"):
            if (boot / name).is_file():
                shutil.copyfile(boot / name, output / name)
        if (boot / "serial.log").is_file():
            raw = (boot / "serial.log").read_bytes()
            report["enosys"] = sorted({int(e[2]) for e in TRACE.finditer(raw)
                                       if int(e[2]) < 1000 and int(e[5], 16) == 2**64 - 38})
            if auth:
                entries = [m.start() for m in AUTH_EXEC.finditer(raw)]
                write(output / "auth-exec.json", dict(path=AUTH_PATH, offsets=entries))
            with (output / "syscalls.tsv").open("w") as log:
                log.write("offset\tslot\top\tresult\n")
                for e in TRACE.finditer(raw):
                    if int(e[2]) < 1000:
                        log.write(f"{e.start()}\t{int(e[1])}\t{int(e[2])}\t{e[5].decode()}\n")
    with (output / "fsck.log").open("wb") as out:
        sp.run(["e2fsck", "-fn", disk], stdout=out, stderr=sp.STDOUT, check=True)
    report["fsck"] = 0


def check(arch, image, output, auth=None):
    output.mkdir(mode=0o700, parents=True, exist_ok=False)
    report = dict(arch=arch, image=digest(image / "glenda.img"), server="openssh", status="fail")
    try:
        with tempfile.TemporaryDirectory() as temp, ssh.Forward() as forward:
            session(arch, image, Path(temp), output, report, forward, auth)
        require(not Path(temp).exists() and not forward.directory.exists(), "cleanup")
        report.update(temporary_files_removed=True, status="pass")
    finally:
        write(output / "report.json", report)


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=(*ARCHES, "loongarch64"))
    parser.add_argument("--image", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--loongarch64-auth", nargs=2, metavar=("PATH", "SHA256"),
                        help="select a separate, pinned LoongArch64 OpenSSH authentication helper")
    args = parser.parse_args()
    check(args.arch, args.image.resolve(), args.output, args.loongarch64_auth)
