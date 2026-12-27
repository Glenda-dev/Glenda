#!/usr/bin/env python3
"""Boot an ext4 Linux root on Glenda with a serial console or loopback SSH."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.dont_write_bytecode = True
sys.path.insert(0, str(ROOT / "tests/boot"))
sys.path.insert(0, str(ROOT / "tools/alpine"))
import ssh_session as ssh
from media import PLATFORMS, devices, firmware  # noqa: E402
from qemu_platform import terminal_serial, kernel_args  # noqa: E402


class ExistingAuthorization(RuntimeError):
    """The guest reported an existing authorization path before setup."""


class MissingServer(RuntimeError):
    """No usable Dropbear server or supported signed offline source."""


class StoppedSessionError(RuntimeError):
    """An SSH failure followed by a verified clean guest shutdown."""


class BootError(RuntimeError):
    """The initial shell prompt never appeared."""

    def __init__(self, pending=b"", *, exited=False):
        super().__init__()
        self.exited = exited
        self.detail = guest_diagnostic(pending)


# MiB. The launcher's default is still the larger self-hosting VM.
RAM = {256: 2048, 512: 3072, 1024: 4096, 2048: 8192, 4096: 10240, 6144: 14336, 8192: 16384}
_STAGES = {
    **{f"ROOT_DEVICE bytes={size << 20}".encode(): "ROOT_DEVICE" for size in RAM},
    b"JOURNAL status=0": "JOURNAL",
    b"MOUNT root=2": "MOUNT",
    b"ROOT_AUTHORIZED epoch=1": "ROOT_AUTHORIZED",
    b"FLUSH status=0": "FLUSH",
    b"ENVIRONMENT_REAPED": "ENVIRONMENT_REAPED",
}
_FAILURES = {b"FAIL " + label.encode(): label for label in (
    "resident arena capacity", "root device capacity", "volume read", "volume replay",
    "root mount", "block reset", "environment dispatch",
)}
_BLOCK = re.compile(rb"BLOCK_ERROR op=([3-7]) offset=(0|[1-9][0-9]{0,19}) "
                    rb"bytes=(0|[1-9][0-9]{0,6}) status=-(5|13|16|19|22|75|95|110)")


def guest_diagnostic(pending):
    """Inspect complete records already buffered. Never read more on failure."""
    if not isinstance(pending, (bytes, bytearray)):
        return ""
    stage = failure = block = ""
    for line in re.finditer(rb"^GLENDA:([^\r\n]{1,120})\r?\n", pending, re.M):
        record = line[1]
        if record in _STAGES:
            stage = "stage=" + _STAGES[record]
        elif record in _FAILURES:
            failure = "FAIL " + _FAILURES[record]
        elif not block and (match := _BLOCK.fullmatch(record)):
            op, offset, size, errno = map(int, match.groups())
            # Capacity negotiation passes a guest address in the offset
            # field. Only read/write offsets refer to positions on disk.
            if (op in (4, 5) and 0 < size <= 4 << 20 and (offset | size) % 512 == 0
                    and offset + size <= 8 << 30):
                block = f"BLOCK_ERROR op={op} offset={offset} bytes={size} status=-{errno}"
            elif size == 0 and ((op == 3 and offset < 1 << 64) or (op in (6, 7) and offset == 0)):
                block = f"BLOCK_ERROR op={op} status=-{errno}"
    return " ".join(filter(None, (stage, block, failure)))


def root_volume(arch, disk, persist):
    """Apply xtask's volume selection and verify both alias and target metadata."""
    if disk.is_dir():
        if persist:
            raise ValueError("--persist requires an explicit private raw file")
        folder = disk / arch if (disk / arch).is_dir() else disk
        disk = folder / "system.ext4"
    path = disk.resolve(strict=True)
    if not path.is_file():
        raise ValueError("expected a regular root disk")
    expected = None
    for candidate in dict.fromkeys((disk, path)):
        if candidate.name == "system.ext4":
            manifest, field = candidate.parent / "system/manifest.json", "initial_sha256"
        elif candidate.name == "base.ext4":
            manifest, field = candidate.parent / "manifest.json", "base_sha256"
        else:
            continue
        try:
            manifest.lstat()
        except FileNotFoundError:
            continue
        if persist:
            raise ValueError("--persist requires a private copy without a managed disk manifest")
        info = json.loads(manifest.read_bytes())
        if (not isinstance(info, dict) or info.get("arch") != arch
                or info.get("machine") != PLATFORMS[arch][0]):
            raise ValueError(f"wrong architecture for {candidate.name}")
        identity = (info.get(field), info.get("distribution"))
        if expected is not None and expected != identity:
            raise ValueError("conflicting root disk manifests")
        expected = identity
    if expected is not None:
        with path.open("rb") as stream:
            if expected[0] != hashlib.file_digest(stream, "sha256").hexdigest():
                raise ValueError("changed root disk")
    return path


def command(arch, image, disk, temporary, memory_mib=None, persist=False, trace_events=None, cpus=4):
    """Build QEMU argv with a private vars file. TCG tracing is off by default."""
    media = (image / "glenda.img").resolve(strict=True)
    directory = disk.is_dir()
    disk = root_volume(arch, disk, persist)
    if not disk.is_file() or disk.stat().st_size not in {mib << 20 for mib in RAM}:
        raise ValueError("expected a 256 or 512 MiB, or 1, 2, 4, 6 or 8 GiB raw ext4 disk")
    if memory_mib is None:
        memory_mib = RAM[disk.stat().st_size >> 20] if directory else 16384
    # Physical minimum for one contiguous grant. Firmware may split RAM,
    # so the total required guest RAM can be larger.
    if memory_mib < (disk.stat().st_size >> 20) + 832:
        raise ValueError("insufficient RAM for disk, services and user frames")
    with disk.open("rb") as volume:
        volume.seek(1024)
        sb = volume.read(1024)
        if (sb[56:58] != b"\x53\xef" or int.from_bytes(sb[24:28], "little") != 2
                or int.from_bytes(sb[4:8], "little") * 4096 != disk.stat().st_size):
            raise ValueError("expected a whole-volume ext4 filesystem with 4 KiB blocks")
    if any("," in str(p) for p in (media, disk, temporary)):
        raise ValueError("QEMU drive paths cannot contain commas")
    args = firmware(arch, media, temporary, cpus)
    args[args.index("-m") + 1] = str(memory_mib)
    if "-accel" not in args:
        args.extend(["-accel", "tcg"])
    if trace_events:
        events = trace_events.resolve(strict=True)
        if not events.is_file() or "," in str(events):
            raise ValueError("invalid QEMU trace events file")
        args.extend(["-trace", f"events={events}"])
    return args + devices(arch, disk, snapshot=not persist)


def prepare_ssh(guest, arch):
    # Never pass user commands or host paths to this serial channel.
    ssh.require(arch in PLATFORMS, "unknown guest")
    _, state = guest.command("if test ! -e /root/.ssh && test ! -L /root/.ssh; "
                             "then echo absent; else echo occupied; fi")
    lines = state.splitlines()
    if "occupied" in lines:
        raise ExistingAuthorization("refused existing authorization")
    ssh.require("absent" in lines, "unknown authorization state")
    guest.expect("/ # ")
    # Debian services roots ship dropbear-bin. Only an identified Alpine
    # root with a local package mirror can take the offline install path.
    _, result = guest.command(
        "if test -x /usr/sbin/dropbear && command -v dropbearkey >/dev/null; then echo ready; "
        "elif test -f /etc/debian_version; then echo debian; "
        "elif test -f /etc/alpine-release && grep -qx ID=alpine /etc/os-release "
        "&& test -f /lib/apk/db/installed "
        f"&& test -f /opt/apk/main/{arch}/APKINDEX.tar.gz "
        f"&& test -f /opt/apk/community/{arch}/APKINDEX.tar.gz && test -x /sbin/apk; then echo install; "
        "else echo unsupported; fi")
    if "ready" in result.splitlines():
        return
    if "debian" in result.splitlines():
        raise MissingServer("Debian SSH requires dropbear-bin. Use a Debian services volume.")
    if "unsupported" in result.splitlines():
        raise MissingServer("SSH requires Dropbear and dropbearkey or an Alpine offline mirror.")
    ssh.require("install" in result.splitlines(), "unknown Dropbear state")
    guest.expect("/ # ")
    guest.command(f"apk verify /opt/apk/main/{arch}/APKINDEX.tar.gz "
                  f"/opt/apk/community/{arch}/APKINDEX.tar.gz")
    guest.expect("/ # ")
    guest.command("apk --no-network --no-cache --no-progress --repositories-file /dev/null "
                  "-X /opt/apk/main -X /opt/apk/community add dropbear")
    guest.expect("/ # ")
    guest.command("test -x /usr/sbin/dropbear && command -v dropbearkey >/dev/null")


def ssh_session(cmd, arch, remote):
    # QEMU runs in a separate session. On terminal loss or termination,
    # unwind the SSH client and request a clean guest shutdown before exit.
    with ssh.stop_on_disconnect():
        return _ssh_session(cmd, arch, remote)


def _ssh_session(cmd, arch, remote):
    with ssh.Forward() as forward, subprocess.Popen(
            forward.forward(cmd), stdin=subprocess.PIPE, stdout=subprocess.PIPE,
            stderr=subprocess.DEVNULL, start_new_session=True) as proc:
        monitor_exit = False
        try:
            guest = ssh.Bootstrap(proc)
            try:
                banner = guest.expect("# ", 480)
                if not banner.endswith("/ "):
                    # dash defaults to "# ". Use the same prompt for the
                    # subsequent private console commands on both shells.
                    guest.command("PS1='/ # '; export PS1")
                    guest.expect("/ # ")
            except (RuntimeError, OSError):
                raise BootError(guest.pending, exited=proc.poll() is not None) from None
            monitor_exit = True
            try:
                prepare_ssh(guest, arch)
                status = ssh.foreground_session(guest, forward, remote)
            except BaseException as error:
                # A pre-existing authorization directory must survive refusal.
                # Forward.connect owns cleanup of any directory it created.
                if proc.poll() is None:
                    guest.shutdown(check_authorization=False)
                    monitor_exit = False
                    if isinstance(error, MissingServer):
                        raise StoppedSessionError(f"{error} Guest stopped cleanly.") from None
                    if isinstance(error, ExistingAuthorization):
                        raise StoppedSessionError("SSH refused existing authorization. Guest stopped cleanly.") from None
                    if isinstance(error, ssh.AuthorizationCleanupFailed):
                        raise StoppedSessionError("SSH cleanup check failed. Guest stopped cleanly.") from None
                elif isinstance(error, KeyboardInterrupt):
                    raise RuntimeError("guest exited during interruption") from None
                raise
            guest.shutdown()
            return status
        except (RuntimeError, OSError, subprocess.SubprocessError):
            if monitor_exit:
                detail = guest_diagnostic(guest.pending)
                if proc.poll() is not None:
                    print("QEMU exited before SSH cleanup completed" + (f" ({detail})" if detail else ""),
                          file=sys.stderr)
                elif detail:
                    print(f"Guest diagnostics ({detail})", file=sys.stderr)
            raise
        finally:
            if proc.poll() is None:
                proc.kill()


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cpus", type=int, choices=(1, 2, 4, 8), default=4,
                        help="virtual CPUs for this launch (default 4)")
    parser.add_argument("arch", choices=PLATFORMS)
    parser.add_argument("--image", type=Path, default=ROOT / "target/image/glenda-alpine/release/universal",
                        help="directory containing the universal glenda.img")
    parser.add_argument("--disk", required=True, action="append",
                        help="raw ext4 root, ISA directory or parent of ISA directories")
    parser.add_argument("--memory-mib", type=int, help="RAM in MiB (directory uses disk size, raw file defaults to 16384)")
    parser.add_argument("--trace-events", type=Path,
                        help="optional QEMU events file (default leaves TCG tracing off)")
    parser.add_argument("--persist", action="store_true",
                        help="write directly to a private raw file without a disk manifest (default uses a snapshot)")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--ssh", action="store_true", help="interactive loopback SSH with a temporary key")
    mode.add_argument("--ssh-command", metavar="COMMAND", help="run a guest shell command over SSH without a PTY")
    parser.add_argument("--cmdline", default="", help="kernel command line")
    parser.add_argument("-v", "--verbose", action="store_true")
    mode.add_argument("--shell", action="store_true", help="start a diagnostic shell as PID 1")
    args = parser.parse_args(argv)
    if len(args.disk) != 1 or not args.disk[0]:
        parser.error("supply exactly one nonempty --disk path")
    args.disk = Path(args.disk[0])
    options = vars(args).copy()
    cmdline = options.pop("cmdline")
    shell = options.pop("shell")
    verbose = options.pop("verbose")
    interactive = options.pop("ssh")
    remote = options.pop("ssh_command")
    if interactive and not (sys.stdin.isatty() and sys.stdout.isatty()):
        parser.error("--ssh needs a terminal")
    if remote is not None and not remote.strip():
        parser.error("--ssh-command needs a nonempty command")
    try:
        boot = kernel_args(cmdline, verbose=verbose, shell=shell or interactive or remote is not None)
    except RuntimeError as exc:
        parser.error(str(exc))
    with tempfile.TemporaryDirectory() as tmp:
        try:
            cmd = command(temporary=Path(tmp), **options)
            cmd += boot
            if interactive or remote is not None:
                try:
                    return ssh_session(cmd, args.arch, remote)
                except KeyboardInterrupt:
                    return 130
                except StoppedSessionError as error:
                    print(error, file=sys.stderr)
                    return 255
                except BootError as error:
                    if error.exited or error.detail:
                        reason = "QEMU exited before the shell" if error.exited else "Guest boot failed"
                        print(reason + (f" ({error.detail})" if error.detail else ""), file=sys.stderr)
                    print("SSH unavailable because the guest did not reach the shell. "
                          "Check the disk and --memory-mib. The guest needs contiguous RAM for the root volume. "
                          "Boot without SSH for serial diagnostics.", file=sys.stderr)
                    return 255
                except (OSError, RuntimeError, ValueError, subprocess.SubprocessError):
                    # Never render SSH argv, remote input or the serial transcript.
                    print("SSH setup, transport or shutdown failed", file=sys.stderr)
                    return 255
            if sys.stdin.isatty():
                cmd = terminal_serial(cmd)
            return subprocess.run(cmd).returncode
        except (OSError, RuntimeError, ValueError) as exc:
            parser.error(str(exc))


if __name__ == "__main__":
    sys.exit(main())
