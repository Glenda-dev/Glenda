#!/usr/bin/env python3
"""Use a fresh builder volume to verify SSH persistence, snapshots and refusal."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import subprocess as sp
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tests/ssh"))
import cli_summary
from drive_pty import interactive, interrupt

TOOLS = ROOT / "tools/selfhost"
sys.path.insert(0, str(TOOLS))
import rebuild
from console import digest, require

SIZES = (4, 6, 8)


def inspect(disk, command, *, missing=False):
    result = sp.run(["debugfs", "-R", command, disk], cwd=disk.parent, capture_output=True,
                    check=True, env=dict(os.environ, LC_ALL="C"))
    # debugfs also exits zero on I/O errors and failed lookups.
    lines = result.stderr.rstrip().splitlines()
    require(lines and lines[0].startswith(b"debugfs "), "missing debugfs diagnostics")
    if missing:
        path = command.removeprefix("stat ").encode()
        require(not result.stdout and lines[1:] ==
                [path + b": File not found by ext2_lookup"], "missing path not confirmed")
    else:
        require(result.stdout and len(lines) == 1, "failed to read guest file")
    return result.stdout


def check_disk(disk, report, phase, arch, size):
    require(disk.stat().st_size == size << 30, "unexpected work disk size")
    log = report / f"{phase}.fsck"
    rebuild.check_volume(disk, log)
    return cli_summary.fsck(log.read_bytes(), arch, size)


def execute(args, data):
    with sp.Popen(args, stdin=sp.PIPE, stdout=sp.PIPE, stderr=sp.PIPE) as proc:
        try:
            stdout, stderr = proc.communicate(data, timeout=900)
        except BaseException:
            if proc.poll() is None:
                interrupt(proc)
            raise
        return sp.CompletedProcess(args, proc.returncode, stdout, stderr)


def run(arch, image, output, work, size=4):
    require(arch in cli_summary.ARCHES and size in SIZES, "unsupported architecture or size")
    disk = work / "root.ext4"
    checks = {}

    def verify(phase):
        checks[phase] = check_disk(disk, output, phase, arch, size)

    before = digest(image / "glenda.img")
    memory_mib = (4 + 2 * size) * 1024
    with (output / "stage.log").open("xb") as log:
        sp.run([sys.executable, "-B", TOOLS / "volume.py", arch, "--linux", "--size", str(size), "--output", disk],
               stdout=log, stderr=sp.STDOUT, check=True, env=dict(os.environ, LC_ALL="C"))
    stage = (output / "stage.log").read_bytes()
    version = cli_summary.SERVERS["dropbear"][1].encode()
    require(stage.endswith(f"{arch} {size} GiB staged fsck passed\n".encode())
            and stage.count(b"gpgv: Good signature") == 1 and b"dropbear=" + version in stage
            and not re.search(rb"ERROR|WARNING|FAILED|Traceback", stage), "volume staging failure")
    require(disk.stat().st_size == size << 30, "unexpected work disk size")
    db = "cat /lib/apk/db/installed"
    installed = inspect(disk, db)
    require(b"P:busybox\n" in installed and b"P:dropbear\n" not in installed, "unexpected preinstalled SSH server")
    args = [sys.executable, "-B", TOOLS / "run.py", arch, "--image", image, "--disk", disk,
            "--memory-mib", str(memory_mib)]
    payload = os.urandom(65537)
    expected = hashlib.sha256(payload).hexdigest()
    remote = ("test ! -t 0 && test ! -t 1 && uname -m && cat > /root/data && cat /root/data && "
              "mv /opt/apk /opt/saved-mirror && printf done >&2 && exit 37")
    result = execute([*args, "--persist", "--ssh-command", remote], payload)
    require(result.returncode == 37 and result.stdout == arch.encode() + b"\n" + payload
            and result.stderr == b"done", f"persistent SSH exit {result.returncode}, "
            f"stdout {len(result.stdout)} bytes, stderr {len(result.stderr)} bytes")
    verify("persist")
    inspect(disk, "stat /opt/apk", missing=True)
    inspect(disk, "stat /root/.ssh", missing=True)
    require(b"P:dropbear\nV:" + version + b"\n" in inspect(disk, db)
            and inspect(disk, "cat /root/data") == payload,
            "missing persistent data or guest cleanup")
    saved = digest(disk)
    print(arch, "persistent offline installation passed", flush=True)
    interactive([*args, "--ssh"], arch, expected)
    verify("snapshot")
    require(saved == digest(disk), "snapshot changed the work disk")
    interactive([*args, "--persist", "--ssh"], arch, expected, stop=signal.SIGTERM)
    verify("interrupt")
    inspect(disk, "stat /root/.ssh", missing=True)
    require(inspect(disk, "cat /root/data") == payload,
            "interrupt left stale authorization or changed persistent data")
    print(arch, "SIGTERM restored terminal and retired authorization", flush=True)
    print(arch, "terminal and snapshot passed", flush=True)
    # Replace the authorization via the actual SSH channel. Teardown must
    # reject the replacement and a later launch must refuse to adopt it.
    marker = os.urandom(32)
    replacement = ("rm /root/.ssh/authorized_keys && rmdir /root/.ssh && "
                   "mkdir -m 700 /root/.ssh && cat >/root/.ssh/authorized_keys && echo replaced")
    changed = execute([*args, "--persist", "--ssh-command", replacement], marker)
    require(changed.returncode == 255 and changed.stdout == b"replaced\n"
            and changed.stderr == b"SSH cleanup check failed. Guest stopped cleanly.\n",
            "altered authorization accepted on shutdown")
    verify("replacement")
    require(inspect(disk, "cat /root/.ssh/authorized_keys") == marker, "replaced authorization removed")
    print(arch, "protected replacement on logout", flush=True)
    failed = execute([*args, "--persist", "--ssh-command", "echo bad >/root/unexpected"], b"")
    require(failed.returncode == 255 and not failed.stdout
            and failed.stderr == b"SSH refused existing authorization. Guest stopped cleanly.\n",
            "accepted existing .ssh or failed to shut down")
    verify("refuse")
    inspect(disk, "stat /root/unexpected", missing=True)
    require(inspect(disk, "cat /root/.ssh/authorized_keys") == marker, "existing authorization directory changed")
    require(before == digest(image/"glenda.img"), "boot disk changed")
    require(tuple(checks) == cli_summary.PHASES and all(
        digest(output / f"{phase}.fsck") == checks[phase] for phase in checks), "changed volume checks")
    return dict(arch=arch, image=before, memory_mib=memory_mib, disk_bytes=disk.stat().st_size,
                bytes=len(payload), persisted=expected, snapshot=saved,
                command_exit=result.returncode, shell_exit=23, interrupted_exit=130,
                replacement_exit=changed.returncode, refused_exit=failed.returncode, fsck=len(checks), fsck_sha256=checks)


if __name__ == "__main__":
    os.umask(0o077)
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("arch", choices=("aarch64", "riscv64", "x86_64"))
    ap.add_argument("--image", type=Path, required=True)
    ap.add_argument("--size", type=int, choices=SIZES, default=4, help="temporary volume size in GiB")
    ap.add_argument("--output", type=Path, required=True)
    opts = ap.parse_args()
    opts.output.mkdir(parents=True, mode=0o700, exist_ok=False)
    with tempfile.TemporaryDirectory() as private:
        result = run(opts.arch, opts.image.resolve(), opts.output, Path(private).resolve(), opts.size)
    (opts.output/"report.json").write_text(json.dumps(result, indent=2)+"\n")
    print(opts.arch, "SSH refusal and cleanup passed")
