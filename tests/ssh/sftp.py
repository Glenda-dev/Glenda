#!/usr/bin/env python3
"""Run OpenSSH SFTP against a disposable Alpine volume across two Glenda boots."""
import argparse
from contextlib import redirect_stdout, suppress
import json
import os
from hashlib import sha256
from pathlib import Path
import re
import signal
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from openssh import ARCHES, SSHD, TRACE, check_events, security_events, ssh, require, digest
from apps.run import checksum

PACKAGES = ("openssh-server", "openssh-keygen", "openssh-sftp-server")
SIZE = 65537


def arguments(client):
    # Preserve the full Forward.client policy. sftp spells the port option -P.
    args = client.args
    require(args[:3] == ["ssh", "-F", "/dev/null"] and args[-1] == "root@127.0.0.1"
            and args[-3] == "-p" and args[-2].isdigit()
            and "StrictHostKeyChecking=yes" in args and "IdentityAgent=none" in args
            and any(str(a).startswith("UserKnownHostsFile=") for a in args), "unexpected SSH policy")
    return ["sftp", "-b", "-", *args[1:-3], "-P", *args[-2:]]


def batch(client, work, reboot, report=None):
    commands = ["cd /root"]
    if not reboot:
        commands += ["mkdir transfer", "put upload.bin transfer/partial", "rename transfer/partial transfer/data.bin"]
    commands += ["cd transfer", "ls -1", "get data.bin download.bin"]
    if reboot:
        commands += ["rm data.bin", "cd ..", "rmdir transfer"]
    # @ suppresses echo, but retains the default stop-on-error batch behavior.
    data = "".join(f"@{c}\n" for c in commands).encode()
    with sp.Popen(arguments(client), cwd=work, start_new_session=True, stdin=sp.PIPE,
                  stdout=sp.PIPE, stderr=sp.PIPE, env=dict(os.environ, LC_ALL="C")) as child:
        deadline = time.monotonic() + 180
        try:
            while True:
                try:
                    listing, errors = child.communicate(data, timeout=.1)
                    break
                except sp.TimeoutExpired:
                    data = None
                    require(time.monotonic() < deadline and client.guest.receive(.01), "lost SFTP")
        finally:
            if child.poll() is None:
                with suppress(ProcessLookupError):
                    os.killpg(child.pid, signal.SIGKILL)
    if child.returncode != 0 or listing.split() != [b"data.bin"]:
        if report is not None:
            report["batch_status"] = dict(exit=child.returncode, listed=len(listing.splitlines()),
                                          downloaded=(work/"download.bin").is_file(),
                                          disconnected=b"Connection closed" in errors)
        raise RuntimeError("SFTP batch failed")
    return digest(work/"download.bin")


def install(g, report):
    ssh.command(g, f"echo {ssh.REPO} >/root/main.repo")
    attempts = {}
    update = ssh.apk_online(g, "update", attempts)
    require(f"{ssh.REPO}/{g.arch}/APKINDEX.tar.gz" in update and "distinct packages available" in update,
            "official index missing")
    verified = ssh.command(g, "apk verify /var/cache/apk/APKINDEX.*.tar.gz")
    indexes = re.findall(r"^(/var/cache/apk/APKINDEX\.[a-f0-9]+\.tar\.gz): OK$", verified, re.M)
    require(len(indexes) == 1, "unverified package index")
    report["index"] = checksum(g, indexes[0])
    for name in PACKAGES:
        ssh.command(g, "apk info -e " + name, status=1)
    output = ssh.apk_online(g, "add " + " ".join(PACKAGES), attempts)
    require("OK:" in output and "ERROR" not in output, "apk installation")
    versions = {}
    for name in PACKAGES:
        found = re.findall(r"Installing " + name + r" \(([a-zA-Z0-9+_.-]+)\)", output)
        require(len(found) == 1, "missing OpenSSH package")
        versions[name] = found[0]
    report.update(versions=versions, apk_retries=len(attempts.get("retries", [])))


def verify_server(arch, serial, server):
    """Bracket one authenticated connection, including the external subsystem."""
    check_events(security_events(arch, serial), False)
    matches = list(re.finditer(rb"GLENDA:IMAGE slot=(\d+) pid=\d+ kind=0 path=" +
                               re.escape(server.encode()) + rb" detail=", serial))
    require(len(matches) == 1, "missing or repeated external SFTP server")
    image = matches[0]
    prctl = 157 if arch == "x86_64" else 167
    results = [int(e[5], 16) for e in TRACE.finditer(serial, image.end())
               if e[1] == image[1] and int(e[2]) == prctl and int(e[3], 16) == 4 and int(e[4], 16) == 0]
    require(results == [0], "missing successful PR_SET_DUMPABLE")


def verify_disk(disk, payload, reboot):
    """Only called after the guest has exited. Do not trust debugfs exit alone."""
    def debug(command):
        return sp.run(["debugfs", "-R", command, disk], check=True, capture_output=True,
                      env=dict(os.environ, LC_ALL="C"))

    absent = ["/root/.ssh", "/root/transfer" if reboot else "/root/transfer/partial"]
    for name in absent:
        result = debug("stat " + name)
        require(not result.stdout and b"File not found" in result.stderr, "unexpected leftover")
    if not reboot:
        data = debug("cat /root/transfer/data.bin").stdout
        require(len(data) == SIZE and sha256(data).hexdigest() == payload, "wrong persisted upload")


def boot(arch, image, work, disk, forward, report, layer, reboot):
    def launch(arch, image, disk, directory):
        cmd = ssh.firmware(arch, image/"glenda.img", directory, 1) + ssh.devices(arch, disk)
        return forward.forward(cmd)

    phase = "reboot" if reboot else "first"
    report["stage"] = phase
    folder = work/phase
    with ssh.Guest(arch, folder, disk, image=image, cmd_builder=launch) as g:
        identity = json.loads((folder/"launch.json").read_bytes())
        require(identity["layer"] == layer and all(identity[k] == report[k] for k in ("image", "manifest")),
                "changed boot identity")
        ssh.command(g, "/usr/local/bin/probe net", "GLENDA:PROBE PASS net")
        if not reboot:
            report["stage"] = "apk"
            install(g, report)
        report["stage"] = phase + "-subsystem"
        for name, version in report["versions"].items():
            ssh.command(g, f"apk info -e {name}={version}")
        files = ssh.command(g, "apk info -L openssh-sftp-server")
        paths = re.findall(r"^/?(usr/(?:lib/ssh|libexec(?:/openssh)?)/sftp-server)$", files, re.M)
        require(len(paths) == 1, "missing external subsystem")
        server = "/" + paths[0]
        ssh.command(g, "test -x " + server)
        binary = checksum(g, server)
        if reboot:
            require(binary == report["server_sha256"], "changed SFTP executable")
            require(checksum(g, "/root/transfer/data.bin") == report["payload"], "lost upload")
        else:
            report["server_sha256"] = binary
            ssh.command(g, f"echo 'Subsystem sftp {server}' >>/root/trial.conf")
        report["stage"] = phase + "-connect"
        with forward.connect(g, server="openssh") as client:
            report["stage"] = phase + "-batch"
            if not reboot:
                (folder/"upload.bin").write_bytes(os.urandom(SIZE))
                report["payload"] = digest(folder/"upload.bin")
            g.expect("/ # ")
            g.command(":")
            start = g.pos
            received = batch(client, folder, reboot, report)
            g.expect("/ # ")
            g.command(":")
            report["stage"] = phase + "-trace"
            verify_server(arch, bytes(g.serial[start:g.pos]), server)
            require(received == report["payload"], "wrong download")
        report["stage"] = phase + "-cleanup"
        if reboot:
            ssh.command(g, "test ! -e /root/transfer")
        else:
            require(checksum(g, "/root/transfer/data.bin") == received, "wrong upload")
        ssh.command(g, "test ! -e /root/.ssh && test ! -e /run/trial && sync")
        g.expect("/ # ")
        g.send("exit 0")
        g.finish(90)
        require(b"GLENDA:FLUSH status=0" in g.serial and not ssh.storage_fault(g.serial)
                and b"GLENDA:FAIL" not in g.serial and b"GLENDA:DENIED" not in g.serial, "shutdown")
    result = json.loads((folder/"result.json").read_bytes())
    report["stage"] = phase + "-fsck"
    fsck = sp.run(["e2fsck", "-fn", disk], check=True, stdout=sp.PIPE, stderr=sp.STDOUT,
                  env=dict(os.environ, LC_ALL="C"))
    ssh.check_fixture_fsck(fsck.stdout, arch)
    verify_disk(disk, report["payload"], reboot)
    require(result["layer"] == digest(disk), "disk changed during fsck")
    report[phase] = dict(initial_layer=layer, final_layer=result["layer"], download=received,
                         listing=["data.bin"], fsck=0, authorization_removed=True, disk_checked=True,
                         external_server=True, dumpable_disabled=True, privilege_separation=True)
    return result["layer"]


def check(arch, image, output):
    output.mkdir(mode=0o700, parents=True)
    report = dict(status="fail", arch=arch, stage="prepare", bytes=SIZE)
    try:
        with tempfile.TemporaryDirectory() as temp:
            work = Path(temp)
            disk = work/"root.ext4"
            config = work/"sshd_config"
            config.write_text(SSHD)
            trace = work/"trace"
            trace.write_text("all\n")
            base = ssh.prepare_layer(arch, disk, None, {"/root/trial.conf": config, "/etc/glenda.trace": trace})
            report.update(source=base["source"], image=digest(image/"glenda.img"), manifest=digest(image/"boot.index"))
            layer = base["initial_sha256"]
            for reboot in (False, True):
                with ssh.Forward() as forward:
                    layer = boot(arch, image, work, disk, forward, report, layer, reboot)
                require(not forward.directory.exists(), "client key cleanup")
        require(not work.exists(), "work directory cleanup")
        report.pop("stage")
        report.update(status="pass", temporary_files_removed=True, transfer_removed=True)
    finally:
        (output/"report.json").write_text(json.dumps(report, indent=2, sort_keys=True)+"\n")


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=ARCHES)
    parser.add_argument("--image", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    try:
        with ssh.stop_on_disconnect(), open(os.devnull, "w") as sink, redirect_stdout(sink):
            check(args.arch, args.image.resolve(strict=True), args.output)
    except KeyboardInterrupt:
        return 130
    except Exception:
        print("SFTP regression failed", file=sys.stderr)
        return 1
    print(args.arch, "SFTP passed")
    return 0


if __name__ == "__main__":
    sys.exit(main())
