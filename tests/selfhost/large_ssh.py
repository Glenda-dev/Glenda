#!/usr/bin/env python3
"""Use a fresh builder volume to verify SSH persistence, snapshots and refusal."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import signal
import subprocess as sp
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tests/ssh"))
from drive_pty import interactive, interrupt

TOOLS = ROOT / "tools/selfhost"
SIZES = (4, 6, 8)


def require(ok, why):
    if not ok:
        raise RuntimeError(why)


def digest(path):
    with path.open('rb') as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def inspect(disk, command):
    args = ["debugfs", "-R", command, disk]
    return sp.run(args, cwd=disk.parent, capture_output=True, check=True).stdout


def check_disk(disk, report, phase):
    with (report / f"{phase}.fsck").open("xb") as out:
        sp.run(["e2fsck", "-fn", disk], check=True, stdout=out, stderr=sp.STDOUT)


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
    disk = work / "root.ext4"
    before = digest(image / "glenda.img")
    memory_mib = (4 + 2 * size) * 1024
    with (output / "stage.log").open("xb") as log:
        sp.run([sys.executable, "-B", TOOLS / "volume.py", arch, "--linux", "--size", str(size), "--output", disk],
               stdout=log, stderr=sp.STDOUT, check=True)
    require(disk.stat().st_size == size << 30, "unexpected work disk size")
    db = "cat /lib/apk/db/installed"
    require(b"P:dropbear\n" not in inspect(disk, db), "unexpected preinstalled SSH server")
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
    check_disk(disk, output, "persist")
    require(b"P:dropbear\n" in inspect(disk, db) and not inspect(disk, "stat /opt/apk")
            and not inspect(disk, "stat /root/.ssh") and inspect(disk, "cat /root/data") == payload,
            "missing persistent data or guest cleanup")
    saved = digest(disk)
    print(arch, "persistent offline installation passed", flush=True)
    interactive([*args, "--ssh"], arch, expected)
    check_disk(disk, output, "snapshot")
    require(saved == digest(disk), "snapshot changed the work disk")
    interactive([*args, "--persist", "--ssh"], arch, expected, stop=signal.SIGTERM)
    check_disk(disk, output, "interrupt")
    require(not inspect(disk, "stat /root/.ssh") and inspect(disk, "cat /root/data") == payload,
            "interrupt left stale authorization or changed persistent data")
    print(arch, "SIGTERM restored terminal and retired authorization", flush=True)
    print(arch, "terminal and snapshot passed", flush=True)
    # Replace the authorization via the actual SSH channel. Teardown must
    # reject the replacement and a later launch must refuse to adopt it.
    marker = os.urandom(32)
    replacement = ("rm /root/.ssh/authorized_keys && rmdir /root/.ssh && "
                   "mkdir -m 700 /root/.ssh && cat >/root/.ssh/authorized_keys && echo replaced")
    changed = execute([*args, "--persist", "--ssh-command", replacement], marker)
    require(changed.returncode == 255 and changed.stdout == b"replaced\n" and b"SSH" in changed.stderr,
            "altered authorization accepted on shutdown")
    check_disk(disk, output, "replacement")
    require(inspect(disk, "cat /root/.ssh/authorized_keys") == marker, "replaced authorization removed")
    print(arch, "protected replacement on logout", flush=True)
    failed = execute([*args, "--persist", "--ssh-command", "echo bad >/root/unexpected"], b"")
    require(failed.returncode == 255 and not failed.stdout and b"SSH" in failed.stderr, "accepted existing .ssh")
    check_disk(disk, output, "refuse")
    require(inspect(disk, "cat /root/.ssh/authorized_keys") == marker
            and not inspect(disk, "stat /root/unexpected"), "existing authorization directory changed")
    require(before == digest(image/"glenda.img"), "boot disk changed")
    checks = {phase: digest(output / f"{phase}.fsck")
              for phase in ("persist", "snapshot", "interrupt", "replacement", "refuse")}
    return dict(arch=arch, image=before, memory_mib=memory_mib, disk_bytes=disk.stat().st_size,
                bytes=len(payload), persisted=expected, snapshot=saved,
                command_exit=37, shell_exit=23, interrupted_exit=130,
                replacement_exit=255, refused_exit=255, fsck=len(checks), fsck_sha256=checks)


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
