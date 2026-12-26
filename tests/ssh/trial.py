#!/usr/bin/env python3
"""Verify a trusted SSH trial archive in a disposable Linux working directory."""
import argparse
from contextlib import contextmanager
import ctypes
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess as sp
import sys
import tarfile
import tempfile
import time

sys.dont_write_bytecode = True
from drive_pty import interactive

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools/alpine"))
from ssh_session import Bootstrap, packages, require

ARCHES = ("aarch64", "riscv64", "x86_64")
SIZE = 65537


def architectures(results):
    candidates = (*ARCHES, "loongarch64")
    require(isinstance(results, dict) and set(results) in (set(ARCHES), set(candidates)),
            "unexpected release architectures")
    return tuple(a for a in candidates if a in results)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def verify(root):
    files = sorted(root.rglob("*"))
    require(all(not p.is_symlink() and (p.is_file() or p.is_dir()) for p in files), "bad entry")
    manifest = root / "SHA256SUMS"
    sums = "".join(f"{digest(p)}  {p.relative_to(root)}\n"
                   for p in files if p.is_file() and p != manifest)
    require(sums and manifest.read_bytes() == sums.encode(), "bundle checksum mismatch")


def unpack(archive, expected, work):
    # Hash the same private bytes that zstd will read, before any parsing.
    require(re.fullmatch("[0-9a-f]{64}", expected), "expected an independent SHA-256")
    copy = work / "input.tar.zst"
    shutil.copyfile(archive, copy)
    require(digest(copy) == expected, "archive checksum mismatch")
    dest = work / "unpacked"
    dest.mkdir()
    with tempfile.TemporaryFile(dir=work) as raw:
        sp.run(["zstd", "-dc", "--", copy], check=True, timeout=300,
               stdout=raw, stderr=sp.DEVNULL, stdin=sp.DEVNULL)
        raw.seek(0)
        with tarfile.open(fileobj=raw, mode="r:") as tar:
            for member in tar:
                name = Path(member.name)
                require(name.parts and not name.is_absolute() and ".." not in name.parts
                        and (member.isdir() or member.isfile()), "unexpected tar entry")
                path = dest / name
                if member.isdir():
                    path.mkdir()
                else:
                    with tar.extractfile(member) as src, path.open("xb") as out:
                        shutil.copyfileobj(src, out)
                    if path.suffix in (".img", ".ext4"):
                        path.chmod(0o400)
    root, = dest.iterdir()
    verify(root)
    return root


def children():
    return [int(pid) for pid in Path("/proc/thread-self/children").read_text().split()]


def reap():
    # The launcher may start QEMU in another session. As a dedicated Linux
    # subreaper, we adopt even those children if their parent times out.
    leaked = children()
    deadline = time.monotonic() + 10
    while pids := children():
        for pid in pids:
            if not os.waitpid(pid, os.WNOHANG)[0]:
                os.kill(pid, signal.SIGKILL)
        require(time.monotonic() < deadline, "child cleanup timeout")
        time.sleep(.02)
    require(not leaked, "launcher left descendants")


@contextmanager
def invocation(work, arch, phase):
    print(arch, phase, file=sys.stderr, flush=True)
    with tempfile.TemporaryDirectory(dir=work) as td:
        previous = os.environ.get("TMPDIR")
        os.environ["TMPDIR"] = td
        try:
            yield
        finally:
            if previous is None:
                del os.environ["TMPDIR"]
            else:
                os.environ["TMPDIR"] = previous
            reap()
            require(not any(Path(td).iterdir()), "temporary files leaked")


def serial(args, arch, alpine):
    with sp.Popen(args, stdin=sp.PIPE, stdout=sp.PIPE, stderr=sp.STDOUT,
                  start_new_session=True) as proc:
        try:
            guest = Bootstrap(proc)
            guest.expect("/ # ", timeout=180)
            token = os.urandom(16).hex()
            _, text = guest.command("uname -m && cat /etc/alpine-release && echo $$ && "
                                    f"echo {token} > /root/trial-{token} && sync && "
                                    f"cat /root/trial-{token} && rm /root/trial-{token}")
            require(all(x in text.splitlines() for x in (arch, alpine, "1", token)), "serial mismatch")
            guest.shutdown(check_authorization=False)
        finally:
            if proc.poll() is None:
                proc.kill()


def run(args, *options, data=b""):
    return sp.run([*args, *options], input=data, capture_output=True, timeout=660,
                  start_new_session=True)


def streams(args, arch):
    payload = os.urandom(SIZE)
    marker = os.urandom(16).hex()
    cmd = f"test ! -t 0 && test ! -t 1 && uname -m && cat && printf {marker} >&2 && exit 37"
    result = run(args, "--ssh-command", cmd, data=payload)
    require(result.returncode == 37 and result.stdout == arch.encode() + b"\n" + payload
            and result.stderr == marker.encode(), "wrong SSH streams or status")


def rejected(result, reason):
    require(result.returncode == 1 and not result.stdout and
            result.stderr == b"Cannot launch Glenda: " + reason + b"\n", "wrong rejection")


@contextmanager
def flipped(path, offset):
    mode = path.stat().st_mode & 0o777
    path.chmod(0o600)
    try:
        with path.open("r+b") as stream:
            stream.seek(offset)
            original = stream.read(1)
            stream.seek(offset)
            stream.write(bytes([original[0] ^ 1]))
            stream.flush()
            try:
                yield
            finally:
                stream.seek(offset)
                stream.write(original)
    finally:
        path.chmod(mode)


def negatives(root, work, args, arch):
    with flipped(root / "glenda.img", 512), invocation(work, arch, "gpt"):
        rejected(run(args, "--check"), b"changed universal disk")
    mirror = root / "ssh"
    manifest = mirror / arch / "manifest.json"
    original = manifest.read_bytes()
    info = json.loads(original)
    apk = next(path for name, path, _, _ in packages(mirror, arch) if name == "dropbear")
    options = ("--ssh-command", "echo UNEXPECTED; exit 41")
    with flipped(apk, 256):
        with invocation(work, arch, "apk-digest"):
            rejected(run(args, *options), b"wrong cached package")
        info["packages"]["dropbear"]["sha256"] = digest(apk)
        try:
            manifest.write_text(json.dumps(info, sort_keys=True) + "\n")
            with invocation(work, arch, "apk-signature"):
                rejected(run(args, *options), b"guest command failed: apk")
        finally:
            manifest.write_bytes(original)


def exercise(root, work, arch, alpine):
    args = [sys.executable, "-B", root / "run.py", arch]
    init = (root / "prepare_launch.py").is_file()
    with invocation(work, arch, "check"):
        result = run(args, "--check")
        require(result.returncode == 0 and not result.stderr and
                result.stdout.startswith(f"{arch} verified for Alpine {alpine} with ".encode()),
                "check failed or local firmware/emulator mismatch")
    if init:
        with invocation(work, arch, "init"):
            test = Path(__file__).resolve().parents[1] / "alpine/serial_pty.py"
            result = run([sys.executable, "-B", test, arch, "--bundle", root])
            require(result.returncode == 0 and json.loads(result.stdout) ==
                    dict(arch=arch, launcher="bundle", alpine=alpine, boot="init",
                         terminal_restored=True, environment_reaped=True, status="pass"),
                    "serial login or OpenRC check failed")
    with invocation(work, arch, "serial"):
        serial([*args, "--shell"] if init else args, arch, alpine)
    with invocation(work, arch, "binary"):
        streams(args, arch)
    with invocation(work, arch, "pty"):
        interactive([*args, "--ssh"], arch)
    with invocation(work, arch, "hangup"):
        interactive([*args, "--ssh"], arch, stop=signal.SIGHUP, stopped_exit=129)
    negatives(root, work, args, arch)
    verify(root)
    return dict(check=True, serial=True, pid=1, sync_read=True, binary_bytes=SIZE,
                **(dict(init="/sbin/init", openrc=["sysinit", "boot", "default"]) if init else {}),
                stderr_verified=True, command_exit=37, pty_exit=23, hangup_exit=129,
                rejected=["gpt", "apk_digest", "guest_apk"], original_files_verified=True,
                children_and_temp_clean=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("archive", type=Path)
    parser.add_argument("--sha256", required=True, help="independently obtained archive SHA-256")
    parser.add_argument("--output", type=Path, required=True, help="new directory for report.json")
    args = parser.parse_args()
    os.umask(0o077)
    for sig in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(sig, signal.default_int_handler)
    try:
        # PR_SET_CHILD_SUBREAPER, scoped to this single-threaded CLI.
        require(not children() and ctypes.CDLL(None).prctl(36, 1, 0, 0, 0) == 0, "subreaper unavailable")
        require(not os.path.lexists(args.output), "output exists")
        with tempfile.TemporaryDirectory() as td:
            work = Path(td)
            root = unpack(args.archive, args.sha256, work)
            main = json.loads((root / "main-public.json").read_bytes())
            alpine = main["alpine"]
            image = digest(root / "glenda.img")
            require(re.fullmatch(r"\d+\.\d+\.\d+", alpine) and main["image"] == image,
                    "unexpected release")
            results = {a: exercise(root, work, a, alpine) for a in architectures(main["results"])}
        require(digest(args.archive) == args.sha256, "source archive changed")
        report = dict(status="pass", archive_sha256=args.sha256, image_sha256=image,
                      alpine=alpine, results=results)
        args.output.mkdir(mode=0o700, parents=True)
        (args.output / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    except (Exception, KeyboardInterrupt) as exc:
        # Never echo subprocess output, command arguments, private paths or keys.
        print("Trial failed:", type(exc).__name__, file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
