"""Run a Glenda firmware boot with isolated pflash, serial and a persistent disk."""

import contextlib
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import select
import signal
import subprocess as sp
import sys
import time

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tests/boot"))
from media import devices, firmware, TARGET, PLATFORMS  # noqa: E402
from qemu_platform import check_cpus, kernel_args  # noqa: E402

IMAGE = TARGET / "image/glenda-alpine/release/universal"
TRACE = re.compile(rb"GLENDA:TRACE t=(\d+) a=(\d+) b=0x([\da-f]+) c=0x([\da-f]+) d=0x([\da-f]+)\r?\n")
ANSI = re.compile(rb"\x1b\[[0-9;?]*[a-zA-Z]")


def require(ok, msg):
    if not ok:
        raise RuntimeError(msg)


def digest(path):
    with Path(path).open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def check_fixture_fsck(data, arch):
    """Require a complete read-only e2fsck pass on an Alpine test layer."""
    lines = data.decode().splitlines()
    require(len(lines) == 7 and lines[0].startswith("e2fsck ") and
            all(line.startswith(f"Pass {i}: ") for i, line in enumerate(lines[1:6], 1))
            and re.fullmatch(rf"alp-{arch}: \d+/\d+ files \([0-9.]+% non-contiguous\), \d+/\d+ blocks",
                             lines[-1]) and not re.search(rb"error|warning|modified", data, re.I),
            "incomplete or failed filesystem check")


def products(image, arch):
    """A guest build exports its independent ELF products next to the ESP."""
    root = image if (image / "bin").is_dir() else TARGET
    return root / f"bin/glenda-{arch}-alpine/release/{arch}"


def copy_layer(source, dest):
    require(not dest.exists() and not dest.is_symlink(), f"layer exists: {dest}")
    sp.run(["cp", "--reflink=auto", "--sparse=always", source, dest], check=True)
    dest.chmod(0o600)
    require(not source.samefile(dest) and digest(source) == digest(dest), "bad volume clone")


def clean(data):
    return ANSI.sub(b"", TRACE.sub(b"", data)).replace(b"\r", b"")


def spanning_trace(raw, offset):
    """Return a complete trace only when the recorded offset cuts through it."""
    prefix = b"GLENDA:TRACE "
    line = raw.rfind(b"\n", 0, offset) + 1
    start = raw.rfind(prefix, line, offset + len(prefix) - 1)
    if start >= 0:
        match = TRACE.match(raw, start)
        if match and match.start() < offset < match.end():
            return match
    return None


def terminal_record(raw, offset):
    """Recognize only a whole, verified control sequence crossing the cut."""
    if trace := spanning_trace(raw, offset):
        return trace
    start = raw.rfind(b"\x1b", raw.rfind(b"\n", 0, offset) + 1, offset)
    if start >= 0:
        sequence = ANSI.match(raw, start)
        if sequence and offset < sequence.end():
            return sequence
    return None


def clean_interval(raw, start, end=None):
    """Strip complete trace and terminal records, including across edges."""
    if end is None:
        end = len(raw)
    require(type(start) is int and type(end) is int and 0 <= start < end <= len(raw),
            "invalid serial interval")
    # The sender records the receive buffer length, which can fall anywhere
    # inside a trace. Live command output strips that trace as a single record.
    # Never extend either boundary or discard a partial, unrecognized line.
    if trace := terminal_record(raw, start):
        start = trace.end()
    if trace := terminal_record(raw, end):
        end = trace.start()
    return clean(raw[start:end])


def command_interval(inputs, raw, command):
    """Locate one guest command and its tagged exit in the raw serial stream.

    A terminal can echo the same input both before and after the next shell
    prompt. Echoes and line wrapping are unsuitable as command boundaries.
    """
    prefix = re.escape(command + r"; printf '\n%s=%s\n' ")
    pattern = re.compile(prefix + r'(G_[a-f0-9]{10}) "\$\?"\n')
    matches = [(i, match[1]) for i, row in enumerate(inputs)
               if (match := pattern.fullmatch(row["data"]))]
    require(len(matches) == 1, "missing or repeated command input")
    i, tag = matches[0]
    start = inputs[i]["offset"]
    end = inputs[i+1]["offset"] if i+1 < len(inputs) else len(raw)
    text = clean_interval(raw, start, end).decode(errors="replace")
    exits = list(re.finditer("^" + tag + r"=(\d+)$", text, re.M))
    require(len(exits) == 1, "missing or repeated command exit")
    return text, exits[0]


def recorded_command(directory, command, program):
    """Require exactly one matching executable before the tagged exit."""
    inputs = json.loads((directory/"input.json").read_bytes())
    raw = (directory/"serial.log").read_bytes()
    text, status = command_interval(inputs, raw, command)
    launched = list(re.finditer(r"GLENDA:IMAGE slot=\d+ pid=\d+ kind=0 path=" +
                                re.escape(program) + r" detail=[^\n]*\n", text))
    require(len(launched) == 1 and launched[0].end() <= status.start(),
            "missing command execution or exit")
    return int(status[1]), text[launched[0].end():status.start()]


def credentials(arch):
    path = TARGET / "alpine" / arch / "system/credentials.json"
    require(path.stat().st_mode & 0o077 == 0, "unsafe login fixture permissions")
    return json.loads(path.read_text())


def login_reader(data, arch=None):
    """Match the authentic login task's no-echo transition and blocked read.

    BusyBox writes its password prompt *before* applying its new termios.
    A prompt alone is not a safe time to type a secret into the UART.
    """
    images = list(re.finditer(rb"GLENDA:IMAGE slot=(\d+) pid=(\d+) kind=0 path=/bin/login detail=[^\n]*\n", data))
    require(len(images) == 1, "missing or repeated login program")
    image = images[0]
    slot, pid = int(image[1]), int(image[2])
    prompt = data.find(b"Password:", image.end())
    require(prompt >= 0, "password prompt outside login")
    ioctl, read = (16, 0) if arch == "x86_64" else (29, 63)
    disabled = confirmed = blocked = False
    for event in TRACE.finditer(data, prompt):
        if int(event[1]) != slot:
            continue
        op = int(event[2])
        a, b, c = (int(event[k], 16) for k in (3, 4, 5))
        if op == 1014 and a == 0:  # successful terminal setting, fd / pid / ECHO
            disabled = b == pid and c == 0
            confirmed = blocked = False
        elif op == ioctl and a == 0 and b in (0x5402, 0x5403, 0x5404):
            confirmed = disabled and c == 0
            disabled = blocked = False
        elif op == 1013 and a == read and b == pid:
            require(confirmed, "login waiting for input without confirmed no-echo mode")
            blocked = True
        elif op == read and a == 0:
            blocked = False
    return pid if blocked else None


class Guest:
    """Only the serial cable conveys input. Disk access stops before boot."""

    def __init__(self, arch, directory, disk, image=IMAGE, fixture=None, capture=False, extra=(), link=None,
                 cmd_builder=None, *, cpus=None, cmdline="glenda.log=audit init=/bin/sh"):
        if cpus is None:
            cpus = 4 if cmd_builder is None else 1
        check_cpus(cpus)
        require(cpus == 1 or cmd_builder is None, "custom builder sets its own CPU count")
        self.cpus = cpus
        self.arch = arch
        self.directory = directory
        self.disk = disk
        self.image = image
        self.fixture = fixture
        self.capture = capture
        self.extra = extra
        self.link = link
        self.cmd_builder = cmd_builder
        self.cmdline = cmdline
        self.serial = bytearray()
        self.pos = 0
        self.sent = []
        self.passwords = []
        self.start = time.monotonic()

    def __enter__(self):
        self.directory.mkdir(mode=0o700, parents=True, exist_ok=False)
        media = self.image / "glenda.img"
        if self.disk:
            require(self.disk.is_file() and self.disk.stat().st_mode & 0o200, "missing writable layer")
            require(not any(self.disk.samefile(path) for path in
                        (TARGET / "alpine" / self.arch).glob("*.ext4") if path.name in
                        ("system.ext4", "base.ext4")), "refusing to boot pristine volume")
        if self.cmd_builder:
            require(self.disk and not self.link and not self.fixture, "ambiguous custom launch")
            cmd = self.cmd_builder(self.arch, self.image, self.disk, self.directory)
        else:
            cmd = firmware(self.arch, media, self.directory, self.cpus)
            if self.link:
                require(not self.fixture and not self.capture, "ambiguous network backends")
                prefix = devices(self.arch, None, netdev=None)
                cmd += prefix + self.link.args + devices(self.arch, self.disk, netdev=None)[len(prefix):]
            else:
                cmd += devices(self.arch, self.disk)
        if self.capture:
            cmd += ["-object", f"filter-dump,id=dump,netdev=net0,file={self.directory/'wire.pcap'}"]
        cmd.extend(self.extra)
        if not any(arg.startswith("name=opt/glenda/cmdline,") for arg in cmd):
            cmd.extend(kernel_args(self.cmdline))
        if self.fixture:
            cmd = [sys.executable, str(ROOT/"tests/alpine/network/fixture.py"),
                   "run", self.fixture, "--", *cmd]
        data = {"arch": self.arch, "uefi": PLATFORMS[self.arch][1],
                "command": list(map(str, cmd)), "image": digest(media),
                "manifest": digest(self.image/"boot.index"),
                "layer": digest(self.disk) if self.disk else None}
        (self.directory/"launch.json").write_text(json.dumps(data, indent=2) + "\n")
        self.proc = sp.Popen(cmd, cwd=ROOT, stdout=sp.PIPE, stdin=sp.PIPE,
                             stderr=sp.STDOUT, start_new_session=True, bufsize=0,
                             pass_fds=self.link.fds if self.link else ())
        if self.link:
            self.link.start()
        self.log = (self.directory/"serial.log").open("xb", buffering=0)
        os.fchmod(self.log.fileno(), 0o600)
        return self

    def receive(self, wait):
        if not select.select([self.proc.stdout], [], [], max(wait, 0))[0]:
            return True
        data = os.read(self.proc.stdout.fileno(), 65536)
        if not data:
            return False
        # After submitting a credential, hold the remaining bytes in memory
        # until the complete raw and cleaned streams pass the echo check.
        if not self.passwords:
            self.log.write(data)
        self.serial.extend(data)
        require(len(self.serial) < (512 << 20), "serial capture limit")
        return True

    def send(self, data, secret=False):
        if isinstance(data, str):
            data = data.encode() + b"\n"
        if secret:
            self.passwords.append(data.rstrip())
        self.sent.append({"ms": int(1000 * (time.monotonic()-self.start)), "offset":len(self.serial),
                          "data": "[login credential]" if secret else data.decode(errors="replace")})
        self.proc.stdin.write(data)
        self.proc.stdin.flush()

    def expect(self, marker, timeout=90, *, expect_failure=False):
        marker = marker.encode() if isinstance(marker, str) else marker
        start = self.pos
        end = time.monotonic() + timeout
        offset = start
        while True:
            idx = self.serial.find(marker, offset)
            failure = self.serial.find(b"GLENDA:FAIL", offset)
            if not expect_failure:
                require(failure < 0 or 0 <= idx < failure, f"guest failure in {self.directory}")
            if idx >= 0:
                self.pos = idx + len(marker)
                return bytes(self.serial[start:self.pos])
            offset = max(start, len(self.serial)-max(32, len(marker)))
            if time.monotonic() >= end or not self.receive(min(1, end-time.monotonic())):
                raise RuntimeError(f"missing {marker!r} in {self.directory}")

    def echo_probe(self):
        # Send no terminator until the literal has come back through the
        # line editor. No expansion, command result or prompt can supply it.
        marker = b"# echo-" + secrets.token_hex(9).encode()
        self.send(marker)
        deadline = time.monotonic() + 10
        while marker not in clean(bytes(self.serial[self.pos:])):
            require(time.monotonic() < deadline and self.receive(0.1),
                    f"terminal did not echo input in {self.directory}")
        self.send(b"\n")
        self.expect("~$ ", 10)
        return marker.decode()

    def login(self, name):
        self.expect(" login:", 180)
        self.send(name)
        start = self.sent[-1]["offset"]
        self.expect("Password:", 15)
        deadline = time.monotonic() + 15
        while login_reader(self.serial[start:], self.arch) is None:
            require(time.monotonic() < deadline and self.receive(0.25),
                    "login did not reach a protected terminal read")
        self.send(credentials(self.arch)[name], secret=True)
        return self.expect("# " if name == "root" else "$ ", 45)

    def command(self, command, timeout=60, status=0):
        # Echo cannot satisfy this check. Only the guest shell expands $?.
        tag = "G_" + secrets.token_hex(5)
        self.send(command + "; printf '\\n%s=%s\\n' " + tag + ' "$?"')
        before = self.expect(tag + "=", timeout)
        after = self.expect(b"\n", 10)
        match = re.match(rb"(\d+)\r?\n", after)
        require(match, f"unreadable exit status for {command} in {self.directory}")
        actual = int(match.group(1))
        if status is not None:
            require(actual == status, f"{command} exited {actual} in {self.directory}")
        return actual, clean(before).decode(errors="replace")

    def finish(self, timeout=30):
        self.expect("GLENDA:ENVIRONMENT_REAPED",timeout)
        self.shutdown(timeout)

    def shutdown(self, timeout=30):
        deadline = time.monotonic()+timeout
        while self.receive(0.25):
            require(time.monotonic()<deadline, "emulator did not stop after reap")
        require(self.proc.wait(timeout=10)==0, "unexpected firmware shutdown")

    def __exit__(self, *exc):
        if self.proc.poll() is None:
            with contextlib.suppress(ProcessLookupError):
                os.killpg(self.proc.pid, signal.SIGTERM)
            try:
                self.proc.wait(timeout=3)
            except sp.TimeoutExpired:
                os.killpg(self.proc.pid, signal.SIGKILL)
                self.proc.wait()
        while select.select([self.proc.stdout],[],[],0)[0] and self.receive(0):
            pass
        self.proc.stdin.close()
        self.proc.stdout.close()
        data = clean(bytes(self.serial))
        with self.log:
            if any(secret in data or secret in self.serial for secret in self.passwords):
                (self.directory/"serial.log").unlink(missing_ok=True)
                (self.directory/f"{self.arch}-vars.fd").unlink(missing_ok=True)
                raise RuntimeError("terminal echoed a login secret, transcript discarded") from None
            if self.passwords:
                self.log.write(memoryview(self.serial)[self.log.tell():])
        (self.directory/"console.log").write_bytes(data)
        (self.directory/"input.json").write_text(json.dumps(self.sent,indent=2)+"\n")
        (self.directory/"result.json").write_text(json.dumps({
            "serial":digest(self.directory/"serial.log"), "returncode":self.proc.returncode,
            "layer":digest(self.disk) if self.disk else None,
            "seconds":round(time.monotonic()-self.start,3)},indent=2)+"\n")
        (self.directory/f"{self.arch}-vars.fd").unlink(missing_ok=True)
        if self.link:
            self.link.finish()
