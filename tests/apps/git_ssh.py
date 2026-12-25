#!/usr/bin/env python3
"""Host Git over pinned OpenSSH to a disposable Alpine guest, across a reboot."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import shlex
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT / "tools/selfhost"), str(ROOT / "tests/ssh")]
import ssh
from openssh import SSHD, ARCHES
from apps.run import install, command
from console import digest, require

IMAGE = "cf84aac86dee6a0cffcc95aae587c6e384a545b42673fe06797762f2fa5b508c"
REPO = "/root/trial.git"
BLOB = b"".join(sha256(str(i).encode()).digest() for i in range(1024))
TEXT = "Glenda · 第二次提交\n".encode()


def proxy(g, forward, reboot):
    def console(text):
        g.expect("/ # ", 120)
        return g.command(text)[1]

    public = forward.key.with_suffix(".pub").read_text().strip()
    require(re.fullmatch(r"ssh-ed25519 [A-Za-z0-9+/=]+ trial", public), "client key")
    console("mkdir -m 700 /root/.ssh && mkdir -p /run/sshd")
    console(f"echo '{public}' >/root/.ssh/authorized_keys")
    if not reboot:
        console("ssh-keygen -q -t ed25519 -f /root/trial -N ''")
        forward.pin = console("cat /root/trial.pub")
    client = forward.client(g, forward.pin)
    console("/usr/sbin/sshd -t -f /root/trial.conf")
    console("/usr/sbin/sshd -D -e -f /root/trial.conf >/run/ssh.log 2>&1 & echo $! >/run/daemon")
    console("sleep 1 && kill -0 $(cat /run/daemon)")
    return client


def check_auth(client, forward):
    with ssh.Forward() as other:
        args = client.args.copy()
        args[args.index("-i") + 1] = other.key
        denied = ssh.Client(client.guest, args).run("echo unexpected")
        require(denied.returncode == 255 and b"Permission denied (publickey" in denied.stderr
                and not denied.stdout, "unregistered client")
        bad = other.directory / "bad_hosts"
        bad.write_text(f"[127.0.0.1]:{forward.port} " + other.key.with_suffix(".pub").read_text())
        args = [f"UserKnownHostsFile={bad}" if str(x).startswith("UserKnownHostsFile=") else x
                for x in client.args]
        denied = ssh.Client(client.guest, args).run("echo unexpected")
        require(denied.returncode == 255 and b"Host key verification failed" in denied.stderr
                and not denied.stdout, "wrong host")
    ok = client.run("printf connected; exit 37")
    require(ok.returncode == 37 and ok.stdout == b"connected", "remote exit")


def workflow(client, work, reboot, report):
    writer, reader = work / "writer", work / ("fresh" if reboot else "reader")
    env = ["env", "-i", "PATH=/usr/bin:/bin", f"HOME={work}", "LC_ALL=C",
           "GIT_ALLOW_PROTOCOL=ssh", "GIT_SSH_VARIANT=ssh", "GIT_TERMINAL_PROMPT=0",
           "GIT_CONFIG_NOSYSTEM=1", "GIT_CONFIG_GLOBAL=/dev/null",
           "GIT_SSH_COMMAND=" + shlex.join(list(map(str, client.args[:-1])))]
    for who in ("AUTHOR", "COMMITTER"):
        env += [f"GIT_{who}_DATE=1000000000 +0000", f"GIT_{who}_NAME=Glenda",
                f"GIT_{who}_EMAIL=trial@example.invalid"]
    url = client.args[-1] + ":" + REPO

    def git(folder, *args):
        result = ssh.Client(client.guest, env + ["git", "-C", folder]).run(list(args), timeout=120)
        require(result.returncode == 0, f"git {args[0]} exit {result.returncode}")
        return result.stdout.strip().decode()

    if not reboot:
        require(client.run(f"git init --bare -b main {REPO}").returncode == 0, "bare repo")
        writer.mkdir()
        git(writer, "init", "-b", "main")
        git(writer, "remote", "add", "origin", url)
        (writer / "data.bin").write_bytes(BLOB)
        git(writer, "add", "data.bin")
        git(writer, "commit", "-m", "binary")
        git(writer, "push", "origin", "main")
        report["first"] = git(writer, "rev-parse", "HEAD")
    git(work, "clone", url, reader)
    if not reboot:
        require(git(reader, "rev-parse", "HEAD") == report["first"], "first checkout")
        (writer / "note").write_bytes(TEXT)
        git(writer, "add", "note")
        git(writer, "commit", "-m", "text")
        git(writer, "push", "origin", "main")
        report["tip"] = git(writer, "rev-parse", "HEAD")
        git(reader, "fetch", "origin")
        git(reader, "merge", "--ff-only", "origin/main")
    git(reader, "fsck", "--full", "--strict")
    require(git(reader, "rev-list", "HEAD").splitlines() == [report["tip"], report["first"]]
            and (reader / "note").read_bytes() == TEXT and (reader / "data.bin").read_bytes() == BLOB,
            "history or file mismatch")
    result = client.run(f"cd {REPO} && git fsck --full --strict && git rev-parse HEAD && git show HEAD:data.bin")
    require(result.returncode == 0 and result.stdout == report["tip"].encode() + b"\n" + BLOB,
            "remote fsck or object")


def trial(arch, image, expected, work, forward, free_mib):
    config = work / "config"
    config.write_text(SSHD.replace("HostKey /run/trial", "HostKey /root/trial"))
    disk = work / "root.ext4"
    layer = ssh.prepare_layer(arch, disk, None, {"/root/trial.conf": config})
    report = dict(arch=arch, source=layer["source"], layers=[layer["initial_sha256"]])
    packages = dict(versions={}, install={})

    def launch(arch, image, disk, directory):
        return forward.forward(ssh.firmware(arch, image / "glenda.img", directory, 1) + ssh.devices(arch, disk))

    for reboot in (False, True):
        deadline = time.monotonic() + 600
        while free_mib and int(re.search(r"MemAvailable:\s+(\d+)", Path("/proc/meminfo").read_text())[1]) < free_mib * 1024:
            require(time.monotonic() < deadline, "not enough memory to launch the next VM")
            time.sleep(5)
        boot = work / ("reboot" if reboot else "boot")
        with ssh.Guest(arch, boot, disk, image=image, cmd_builder=launch) as g:
            info = json.loads((boot / "launch.json").read_text())
            require(info["image"] == expected and info["layer"] == report["layers"][-1]
                    and info["manifest"] == report.setdefault("manifest", info["manifest"]), "boot chain")
            command(g, "uname -m", arch)
            command(g, "/usr/local/bin/probe net", "GLENDA:PROBE PASS net")
            if not reboot:
                install(g, ["git", "openssh-server"], packages)
                require(not packages["install"], "package installation")
                report.update(index=packages["index"], packages=packages["versions"])
            command(g, "apk info -e git openssh-server openssh-keygen")
            client = proxy(g, forward, reboot)
            check_auth(client, forward)
            workflow(client, work, reboot, report)
            command(g, "kill $(cat /run/daemon) && rm /root/.ssh/authorized_keys && rmdir /root/.ssh")
            if reboot:
                command(g, "rm /root/trial /root/trial.pub && test ! -e /root/trial")
            command(g, "test ! -e /root/.ssh && sync")
            g.expect("/ # ")
            g.send("exit 0")
            g.finish(90)
            require(b"GLENDA:FLUSH status=0" in g.serial and b"GLENDA:FAIL" not in g.serial
                    and b"GLENDA:DENIED" not in g.serial, "shutdown")
        sp.run(["e2fsck", "-fn", disk], stdout=sp.DEVNULL, stderr=sp.DEVNULL, check=True)
        report["layers"].append(digest(disk))
    report.update(boots=2, auth_rejected=2, wrong_host_rejected=2, ssh_exit=[37, 37],
                  pushes=2, clones=2, fetches=1, git_fsck=4, volume_fsck=2)
    return report


def failure(kind, error, trace):
    # The console helper may put an echoed authorized_keys command in exceptions.
    while trace.tb_next and trace.tb_next.tb_frame.f_code.co_filename == __file__:
        trace = trace.tb_next
    print(f"{kind.__name__} at git_ssh.py line {trace.tb_lineno}", file=sys.stderr)


if __name__ == "__main__":
    sys.excepthook = failure
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=ARCHES)
    parser.add_argument("output", type=Path)
    parser.add_argument("--image", type=Path, default=ROOT / "target/image/glenda-alpine/release/universal")
    parser.add_argument("--sha256", default=IMAGE, help="expected glenda.img digest (defaults to G28)")
    parser.add_argument("--min-free-mib", type=int, default=0, help="wait up to ten minutes before each boot")
    args = parser.parse_args()
    if args.min_free_mib < 0 or args.output.exists():
        parser.error("specify nonnegative free memory and a new output path")
    if digest(args.image / "glenda.img") != args.sha256:
        parser.error("image differs from expected SHA-256")
    with tempfile.TemporaryDirectory() as tmp, ssh.Forward() as forward:
        report = trial(args.arch, args.image.resolve(), args.sha256, Path(tmp), forward, args.min_free_mib)
    require(not Path(tmp).exists() and not forward.directory.exists(), "cleanup")
    report.update(image=args.sha256, binary_sha256=sha256(BLOB).hexdigest(), cleanup=True)
    with args.output.open("x") as out:
        print(json.dumps(report, indent=2), file=out)
