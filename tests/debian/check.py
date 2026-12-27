#!/usr/bin/env python3
"""Debian glibc smoke and persistence tests on a private Glenda volume."""
import argparse
from contextlib import contextmanager
import hashlib
import http.server
import json
import os
from pathlib import Path
import re
import secrets
import shlex
import subprocess as sp
import sys
import tempfile
import threading
import time

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path[:0] = [str(ROOT/"tests/alpine"), str(ROOT/"tools/alpine"), str(ROOT/"tools")]
from console import Guest, TRACE, clean, clean_interval, command_interval, copy_layer, digest, require
from prepare_launch import debug, replace
from selfhost.run import command as qemu_command

ARCH = {"x86_64": ("amd64", 62, "/lib64/ld-linux-x86-64.so.2"),
        "aarch64": ("arm64", 183, "/lib/ld-linux-aarch64.so.1"),
        "riscv64": ("riscv64", 243, "/lib/ld-linux-riscv64-lp64d.so.1"),
        "loongarch64": ("loong64", 258, "/lib64/ld-linux-loongarch-lp64d.so.1")}
DEB = "/var/cache/glenda/hello.deb"
FILE = "/root/glenda-test"


def codename(arch):
    return "forky" if arch == "loongarch64" else "trixie"


def inrelease(arch):
    return f"https://deb.debian.org/debian/dists/{codename(arch)}/InRelease"


def read(path):
    return json.loads(path.read_bytes())


def record(path, data):
    path.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n")


def verify_packages(status, info):
    """Reject partly configured volumes even if the stage was relabelled."""
    installed = {}
    for paragraph in status.decode().strip().split("\n\n"):
        fields = dict(line.split(": ", 1) for line in paragraph.splitlines()
                      if line and not line[0].isspace() and ": " in line)
        name = fields.get("Package")
        require(name and name not in installed and fields.get("Version")
                and fields.get("Architecture") in ("all", ARCH[info["arch"]][0])
                and fields.get("Status") == "install ok installed", "unconfigured Debian package")
        installed[name] = fields["Version"]
    require(installed == info["packages"], "installed Debian package set mismatch")


def validate(arch, source, full):
    info = read(source.parent/"system/manifest.json")
    if arch == "loongarch64":
        require(info.get("suite") == "forky" and info["version"] == "forky/sid"
                and info["debian_arch"] == "loong64", "expected Debian forky loong64")
    else:
        require(info.get("suite", "trixie") == "trixie" and re.fullmatch(r"13\.\d+", info["version"]),
                "expected Debian 13 trixie")
    require(source.is_file() and not source.is_symlink() and digest(source) == info["initial_sha256"]
            and info["arch"] == arch and info["machine"] == ARCH[arch][1]
            and info["distribution"] == "Debian"
            and info["signers"], "wrong Debian image, version or architecture")
    if full:
        require(info["stage"] == "configured" and info["debian_arch"] == ARCH[arch][0],
                "full checks require a configured Debian service volume")
        verify_packages(debug(source, "cat /var/lib/dpkg/status"), info)
        item = info["fixture"]
        require(item["name"] == "hello" and item["path"] == DEB and "hello" not in info["packages"]
                and re.fullmatch(r"[0-9A-Za-z.+:~-]+", item["version"])
                and hashlib.sha256(debug(source, "cat " + DEB)).hexdigest() == item["sha256"],
                "bad offline package")
    return info


def temporary_login(disk):
    # The Debian shadow group differs from Alpine. Retain the actual owner/mode.
    stat = debug(disk, "stat /etc/shadow")
    owner = re.search(rb"User:\s+0\s+Group:\s+(\d+)\s", stat)
    require(owner and b"Type: regular" in stat and b"Links: 1 " in stat
            and re.search(rb"Mode:\s+0640\s", stat), "unsafe Debian shadow")
    password = secrets.token_hex(16)
    hashed = sp.run(["openssl", "passwd", "-6", "-stdin"], input=(password+"\n").encode(),
                    check=True, capture_output=True).stdout.strip()
    require(re.fullmatch(rb"\$6\$[./A-Za-z0-9]{1,16}\$[./A-Za-z0-9]{86}", hashed), "login hash")
    updated, count = re.subn(rb"(?m)^root:[!*][^:\n]*:", b"root:" + hashed + b":",
                             debug(disk, "cat /etc/shadow"))
    require(count == 1, "expected a locked test root account")
    replace(disk, "/etc/shadow", updated, "640", int(owner[1]))
    return password


@contextmanager
def network(token):
    """A loopback-only endpoint reached through QEMU user networking."""
    class Handler(http.server.BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            ok = self.path == "/probe"
            self.send_response(200 if ok else 404)
            self.end_headers()
            if ok:
                self.wfile.write((token + "\n").encode())

    with http.server.HTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield server.server_port
        finally:
            server.shutdown()
            thread.join()


def cmdline(phase, legacy):
    if legacy:
        return ""
    return "glenda.log=audit init=/bin/sh" if phase == "A" else "glenda.log=audit trace=syscalls"


def memory_mib(size):
    sizes = {256: 2048, 512: 3072, 1024: 4096, 2048: 8192, 4096: 10240}
    require(size % (1 << 20) == 0 and size >> 20 in sizes, "unsupported Debian volume size")
    return sizes[size >> 20]


def launch(arch, image, disk, folder, *, cpus=4):
    memory = memory_mib(disk.stat().st_size)
    return qemu_command(arch, image, disk, folder, memory_mib=memory, persist=True, cpus=cpus)


# Run unchanged on the guest and on ordinary Linux for the host unit test.
FIFO = """import errno, os, stat, sys
path=sys.argv[1]
nb=os.O_NONBLOCK
def fails(code,call,*args):
 try: call(*args)
 except OSError as e: assert e.errno==code
 else: raise AssertionError
os.mkfifo(path,0o600)
assert stat.S_ISFIFO(os.stat(path).st_mode)
fails(errno.ENXIO,os.open,path,os.O_WRONLY|nb)
r=os.open(path,os.O_RDONLY|nb)
assert os.read(r,1)==b''
w=os.open(path,os.O_WRONLY|nb)
fails(errno.EAGAIN,os.read,r,1)
n=os.fpathconf(w,'PC_PIPE_BUF')
assert n==4096
block=b'a'*n
used=0
while used < 1<<20:
 try: assert os.write(w,block)==n
 except BlockingIOError: break
 used+=n
assert n<=used<1<<20
assert os.read(r,1)==b'a'
fails(errno.EAGAIN,os.write,w,block)
left=used-1
while left:
 part=os.read(r,min(n,left))
 assert part and part==b'a'*len(part)
 left-=len(part)
fails(errno.EAGAIN,os.read,r,1)
os.unlink(path)
os.mkfifo(path,0o600)
new=os.open(path,os.O_RDWR|nb)
assert os.write(w,b'old')==3
fails(errno.EAGAIN,os.read,new,3)
assert os.write(new,b'new')==3
assert os.read(r,3)==b'old' and os.read(new,3)==b'new'
os.close(w)
assert os.read(r,1)==b''
os.close(r)
os.close(new)
os.unlink(path)
print('fifo ok')
"""


def python_command(code):
    return "python3 -c " + shlex.quote("exec(" + repr(code) + ")")


UDP_ERRORS = """import socket, struct, select
s=socket.socket(2,2)
s.setblocking(False)
dst=('127.0.0.1',53)
assert s.getsockopt(0,11)==0
s.setsockopt(0,11,1)
assert s.getsockopt(0,11)==1
try: s.recvmsg(1,64,8192)
except BlockingIOError: pass
else: raise AssertionError
try: s.sendto(bytes(5000),dst)
except OSError as e: assert e.errno==90
else: raise AssertionError
p=select.poll()
p.register(s,8)
assert p.poll(0)[0][1]&8
b,a,f,d=s.recvmsg(1,64,8192)
assert not b and f&8192 and d==dst and a[0][:2]==(0,11)
assert struct.unpack_from('=IB',a[0][2])==(90,1)
assert not p.poll(0)
s.setsockopt(0,11,0)
assert s.getsockopt(0,11)==0
print('recverr ok')
"""


def online(arch):
    """Use the distribution TLS and signing trust stores without changing APT state."""
    name = codename(arch)
    yield "udp-errors", python_command(UDP_ERRORS), "recverr ok", 0
    yield "dns", "getent ahostsv4 deb.debian.org", r"(?:[0-9]{1,3}\.){3}[0-9]{1,3}\s+STREAM.*", 0
    yield "sources", "cat /etc/apt/sources.list", rf"deb https://deb\.debian\.org/debian {name} main", 0
    curl = ("curl -qfsS --proto =https --connect-timeout 20 --max-time 90 --max-filesize 4194304 "
            "-w 'TLS %{ssl_verify_result} HTTP %{response_code} bytes %{size_download}\\n' "
            "-o /run/InRelease ")
    yield "inrelease", "test ! -e /run/InRelease && " + curl + inrelease(arch), r"TLS 0 HTTP 200 bytes [1-9]\d+", 0
    keyring = "/usr/share/keyrings/debian-archive-keyring.gpg"
    yield "signature", f"sqv --keyring={keyring} --output=/run/Release --cleartext /run/InRelease", None, 0
    yield "origin", "grep -Fx 'Origin: Debian' /run/Release", "Origin: Debian", 0
    yield "codename", f"grep -Fx 'Codename: {name}' /run/Release", f"Codename: {name}", 0
    yield "signed-digest", "sha256sum /run/InRelease", r"[0-9a-f]{64}  /run/InRelease", 0


def udp_loopback():
    return "udp", ("python3 -c 'import socket as s; a=s.socket(2,2); a.settimeout(5); "
                      'a.bind(("127.0.0.1",0)); a.sendto(b"udp",a.getsockname()); '
                      "print(a.recv(8).decode())'"), "udp", 0


def suite(phase, info, token, port, full, legacy, live=False):
    arch = info["arch"]
    if phase == "A":
        yield "arch", "uname -m", arch, 0
        yield "release", "cat /etc/debian_version", re.escape(info["version"]), 0
        yield "glibc", "getconf GNU_LIBC_VERSION", r"glibc 2\.\d+", 0
        yield "shell", "readlink /proc/1/exe", "/bin/sh", 0
        yield "proc-stat", "cat /proc/stat", r"cpu  (?:[0-9]+ ){9}[0-9]+", 0
        yield "console", "tty", "/dev/console", 0
        yield "priority", ("python3 -c 'import os; n=os.getpriority(os.PRIO_PROCESS,0); "
                           "os.setpriority(os.PRIO_PROCESS,0,n); print(n)'"), "0", 0
        yield "bash", "bash -c 'echo $((6 * 7))'", "42", 0
        yield "dpkg-arch", "dpkg --print-architecture", ARCH[arch][0], 0
        yield "pipe", "printf 'one\\ntwo\\n' | tr a-z A-Z | grep TWO", "TWO", 0
        yield "child", "sh -c 'exit 37'", None, 37
        yield "signal", "sleep 50 & p=$!; kill -TERM $p; wait $p", None, 143
        yield "file", (f"echo {token} > {FILE}.tmp && echo durable >> {FILE}.tmp && "
                       f"mv {FILE}.tmp {FILE} && ln {FILE} {FILE}.link && "
                       f"truncate -s 1048576 {FILE}.hole"), None, 0
        for directory in ("run", "tmp"):
            cmd = python_command(FIFO) + f" /{directory}/glenda-fifo-{token}"
            yield "fifo-" + directory, cmd, "fifo ok", 0
        yield "absent", f"cat {FILE}.missing", ".*No such file or directory", 1
        yield "address", "ip -br -4 address", r"eth0\s+UP\s+10\.0\.2\.15/24\s*", 0
        yield "loopback", "ip -4 address show lo", r"\s+inet 127\.0\.0\.1/8 .*", 0
        yield "mac", "ip link show eth0", r"\s+link/ether 52:54:00:12:34:56 .*", 0
        yield "route", "ip route", r"default via 10\.0\.2\.2 dev eth0\s*", 0
        yield "bad-dev", "ip link show missing0", r".*missing0.*does not exist.*", 1
        yield "resolve", "getent hosts localhost", r"(?:127\.0\.0\.1|::1)\s+localhost(?:\s+glenda)?\s*", 0
        yield udp_loopback()
        curl = f"curl -fsS --max-time 15 http://10.0.2.2:{port}"
        yield "tcp", curl+"/probe", token, 0
        yield "http-404", curl+"/missing", ".*404.*", 22
        yield "neighbour", "ip neigh", r"10\.0\.2\.2 dev eth0 lladdr 52:55:0a:00:02:02\s+(?:REACHABLE|STALE)\s*", 0
        if full:
            yield "apt-check", "apt-get check", None, 0
            yield "not-installed", "dpkg-query -W hello", ".*no packages found matching hello.*", 1
            yield "deb", "sha256sum " + DEB, info["fixture"]["sha256"] + "  " + DEB, 0
            yield "bad-package", f"dpkg-deb --info {FILE}", r".*not a Debian format archive.*", 2
            # --no-download also blocks APT's local archive acquisition.
            offline = ("mkdir /run/no-sources && : >/run/empty.list && "
                       "apt-get -y -o Dir::Etc::sourcelist=/run/empty.list -o Dir::Etc::sourceparts=/run/no-sources")
            yield "install", offline + " install " + DEB, ".*Setting up hello .*", 0
        if live:
            yield from online(arch)
        if full and legacy:
            yield "selector", "echo all > /etc/glenda.trace && echo init > /etc/glenda.boot", None, 0
    else:
        yield "init", "readlink /proc/1/exe", "/sbin/init", 0
        yield "tty", "tty", "/dev/ttyS0", 0
        yield "identity", "id -u", "0", 0
        yield "initctl", "stat -c '%F %a %u %g' /run/initctl", "fifo 600 0 0", 0
        yield "runlevel", "runlevel", r"[NS] 2", 0
        yield udp_loopback()
        yield "service-start", "service cron start", None, 0
        yield "service-status", "service cron status", ".*cron is running.*", 0
        yield "service-stop", "before=$(cat /run/crond.pid) && service cron stop && ! kill -0 $before", None, 0
        yield "service-restart", "service cron start && service cron restart", None, 0
        yield "service-exe", 'p=$(cat /run/crond.pid) && readlink /proc/$p/exe', "/usr/sbin/cron", 0
        yield "service-pid", ('p=$(cat /run/crond.pid) && test "$p" != "$before" && kill -0 "$p" '
                              '&& cat /proc/$p/comm'), "cron", 0
    yield "readback", (f"test {FILE} -ef {FILE}.link && test $(stat -c %s {FILE}.hole) = 1048576 "
                       f"&& cat {FILE}.link"), token + "\ndurable", 0
    yield "mounts", "cat /proc/mounts", r"\S+ / ext4 rw .*", 0
    if full:
        yield "package-status", "dpkg-query -W -f='${Status} ${Version}\\n' hello", (
            "install ok installed " + re.escape(info["fixture"]["version"])), 0
        yield "package-program", "LC_ALL=C hello", "Hello, world!", 0
        yield "audit", "dpkg --audit", "", 0
    yield "sync", "sync", None, 0


def protected_reader(raw, arch):
    """Require agetty's exec of login and its confirmed no-echo terminal read."""
    login = list(re.finditer(rb"GLENDA:IMAGE slot=(\d+) pid=(\d+) kind=0 path=/(?:usr/)?bin/login detail=\r?\n", raw))
    if not login:
        return False
    require(len(login) == 1, "multiple login attempts")
    slot, pid = int(login[0][1]), int(login[0][2])
    ioctl, read_nr = (16, 0) if arch == "x86_64" else (29, 63)
    setters = (0x5402, 0x5403, 0x5404, 0x402C542B, 0x402C542C, 0x402C542D)
    pending = None
    confirmed = waiting = False
    for event in TRACE.finditer(raw, login[0].end()):
        if int(event[1]) != slot:
            continue
        op = int(event[2])
        a, b, c = (int(event[i], 16) for i in (3, 4, 5))
        # An echo trace is emitted inside ioctl, immediately before its return
        # on this slot. Never associate a stale echo bit with a later setter.
        previous, pending = pending, None
        waiting = False
        if op == 1014:
            pending = a if b == pid and c == 0 else None
            confirmed = False
        elif op == ioctl and b in setters:
            confirmed = previous == a and c == 0
        elif op == 1013:
            waiting = (confirmed and a == read_nr and b == pid
                       and b"Password:" in raw[login[0].end():event.start()])
        elif op == read_nr:
            confirmed = False
    return waiting


def boot_prompt(g, prompt, timeout):
    try:
        g.expect(prompt, timeout)
    except RuntimeError:
        # Guest.expect stops at the prefix. Preserve the rest of that record.
        deadline = time.monotonic()+2
        while b"GLENDA:FAIL" in g.serial and b"\n" not in g.serial[g.serial.rfind(b"GLENDA:FAIL"):]:
            if time.monotonic() >= deadline or not g.receive(.1):
                break
        raise


def login(g, password):
    boot_prompt(g, "login: ", 600)
    g.send("root")
    start = g.sent[-1]["offset"]
    g.expect("Password:", 90)
    deadline = time.monotonic()+30
    while not protected_reader(g.serial[start:], g.arch):
        require(time.monotonic() < deadline and g.receive(.25), "no protected Debian login read")
    g.send(password, secret=True)
    deadline = time.monotonic()+120
    while True:
        tail = clean(g.serial[max(g.sent[-1]["offset"], len(g.serial)-4096):])
        require(not re.search(rb"GLENDA:FAULT [^\n]*\n", tail), "guest fault during login")
        require(b"Critical error - immediate abort" not in tail, "PAM aborted login session")
        require(b"Login incorrect" not in tail and b"login: " not in tail, "login rejected")
        if b"# " in tail:
            g.pos = len(g.serial)
            return
        require(time.monotonic() < deadline and g.receive(.25), "no authenticated shell")


def poweroff(g):
    g.send("poweroff")
    start = g.sent[-1]["offset"]
    deadline = time.monotonic()+480
    while b"GLENDA:ENVIRONMENT_REAPED" not in g.serial[-4096:]:
        tail = clean(g.serial[max(start,len(g.serial)-4096):])
        require(b"/run/initctl: No such file or directory" not in tail,
                "SysV shutdown cannot reach /run/initctl")
        require(time.monotonic() < deadline and g.receive(.25), "shutdown did not reap the environment")
    g.shutdown(timeout=60)


def wrapped(command):
    return "printf '\\n%s\\n' DT_BEGIN; " + command


def result(text, expected):
    require(text.count("\nDT_BEGIN\n") == 1, "missing or repeated output delimiter")
    body = text.split("\nDT_BEGIN\n")[1]
    body = re.sub(r"GLENDA:(?:IMAGE|COMMIT|FLUSH) [^\n]*\n", "", body).strip("\n")
    if expected == "":
        require(not body, "unexpected output")
    elif expected is not None:
        require(re.search("^" + expected + "$", body, re.M), "unexpected command result")
    return body


def execute(guest, steps):
    for name, command, _, _ in steps:
        print("  " + name, flush=True)
        code, _ = guest.command(wrapped(command), timeout=300, status=None)
        if code:
            print(f"    exit {code}", flush=True)


def boot_issues(raw):
    text = clean(raw)
    # Do not copy terminal data into public summaries. Name only known failures.
    markers = {
        "proc-stat": b"could not open /proc/stat",
        "run-lock": b"mount: /run/lock:",
        "startpar": b"startpar: service(s) returned failure",
        "kernel": b"GLENDA:BLOCK_ERROR",
        "pam-abort": b"Critical error - immediate abort",
        "init": b"INIT: Id ",
    }
    return sorted(name for name, pattern in markers.items() if pattern in text)


def boot_warnings(raw):
    text = clean(raw)
    markers = {
        "ifup-lo-failed": b"ifup: failed to bring up lo",
        "getty-unix-option": b"getty: cannot set option for UNIX socket",
        "vt100-setterm": b"setterm: terminal vt100 does not support --msg",
        "mtab-link": b"Creating compatibility symlink from /etc/mtab",
    }
    return {name: text.count(marker) for name, marker in markers.items() if marker in text}


def inspect(folder, phase, steps, arch, before, image, manifest, size, legacy, *, ram_mib=None):
    raw = (folder/"serial.log").read_bytes()
    inputs = read(folder/"input.json")
    launch, outcome = read(folder/"launch.json"), read(folder/"result.json")
    require(launch["arch"] == arch and launch["layer"] == before and launch["image"] == image
            and launch["manifest"] == manifest and outcome["returncode"] == 0
            and outcome["serial"] == digest(folder/"serial.log"), "boot identity or shutdown mismatch")
    cmd = launch["command"]
    line = cmdline(phase, legacy)
    actual = [arg for arg in cmd if arg.startswith("name=opt/glenda/cmdline,")]
    require(actual == (["name=opt/glenda/cmdline,string=" + line] if line else [])
            and cmd.count("-m") == 1 and cmd[cmd.index("-m")+1] == str(memory_mib(size) if ram_mib is None else ram_mib)
            and not any("snapshot=on" in arg for arg in cmd)
            and f"GLENDA:ROOT_DEVICE bytes={size}".encode() in raw, "wrong root size or boot options")
    text = clean(raw)
    path = "/bin/sh" if phase == "A" else "/sbin/init"
    require(text.count(b"GLENDA:ENTRY\n") == text.count(b"GLENDA:ENVIRONMENT_REAPED") == 1
            and f"pid=1 kind=2 path={ARCH[arch][2]} ".encode() in text
            and f"pid=1 kind=0 path={path} ".encode() in text
            and not re.search(rb"GLENDA:(FAIL|FAULT|DENIED|EXCEPTION|BLOCK_ERROR|STOP_FAILED)", text),
            "wrong PID 1, interpreter or failed guest")
    final = "exit 0\n" if phase == "A" else "poweroff\n"
    require(inputs[-1]["data"] == final, "wrong shutdown command")
    tail = clean_interval(raw, inputs[-1]["offset"])
    require(b"GLENDA:FLUSH status=0\n" in tail and tail.endswith(b"GLENDA:ENVIRONMENT_REAPED\n"),
            "missing shutdown flush or reap")
    if phase == "B":
        issued = inputs[0]["offset"]
        prompt = raw[issued:inputs[1]["offset"]]
        getty = re.findall(rb"GLENDA:IMAGE slot=(\d+) pid=(\d+) kind=0 path=/sbin/getty detail=", raw[:issued])
        login = re.findall(rb"GLENDA:IMAGE slot=(\d+) pid=(\d+) kind=0 path=/(?:usr/)?bin/login detail=", prompt)
        require([row["data"] for row in inputs[:2]] == ["root\n", "[login credential]"]
                and len(getty) == 1 and getty == login and b"Password:" in prompt
                and protected_reader(prompt, arch),
                "getty or login evidence")
        inputs = inputs[2:]
    require(len(inputs) == len(steps)+1, "unexpected input count")
    checks = {"flush": "pass"}
    release = {}
    if re.search(rb"GLENDA:FLUSH status=(?!0\n)", text):
        checks["flush"] = "nonzero guest flush status"
    if phase == "B":
        issues = boot_issues(raw[:issued])
        checks["startup"] = ", ".join(issues) if issues else "pass"
    for i, (name, command, expected, code) in enumerate(steps):
        interval, exit_match = command_interval(inputs[i:i+2], raw, wrapped(command))
        actual = int(exit_match[1])
        try:
            require(actual == code, f"exit {actual}, expected {code}")
            body = result(interval[:exit_match.start()], expected)
            if name in ("address", "loopback", "mac", "route", "neighbour"):
                require("failed:" not in body, "iproute2 ioctl failure")
            if name == "signed-digest":
                release = {"url": inrelease(arch), "sha256": body.split()[0]}
            if name == "install":
                require("E: " not in body and "dpkg: error:" not in body, "package manager error")
            if name == "proc-stat":
                for row in ("cpu0", "intr", "ctxt", "btime"):
                    require(re.search("^" + row + " [0-9]+", body, re.M), "missing " + row)
            if name == "mounts":
                for point, kind in (("/proc", "proc"), ("/sys", "sysfs"), ("/dev", "devtmpfs"),
                                    ("/dev/pts", "devpts"), ("/run", "tmpfs")):
                    require(f" {point} {kind} " in body, "missing mount " + point)
            checks[name] = "pass"
        except RuntimeError as error:
            checks[name] = str(error)
    missing = sorted({int(m[2]) for m in TRACE.finditer(raw)
                      if int(m[2]) < 1000 and int(m[5], 16) == 2**64-38})
    evidence = dict(checks=checks, enosys=missing, after=outcome["layer"], serial=outcome["serial"])
    if phase == "B":
        evidence["boot_warnings"] = boot_warnings(raw[:issued])
    if release:
        evidence["inrelease"] = release
    return evidence


def check_fs(disk, log):
    data = sp.check_output(["e2fsck", "-fn", disk], stderr=sp.STDOUT, env=dict(os.environ, LC_ALL="C"))
    log.write_bytes(data)
    verify_fs(data)


def verify_fs(data):
    lines = data.splitlines()
    require(len(lines) == 7 and lines[0].startswith(b"e2fsck ")
            and all(lines[n].startswith(f"Pass {n}: ".encode()) for n in range(1, 6))
            and re.fullmatch(rb"deb-\w+: \d+/\d+ files \([0-9.]+% non-contiguous\), \d+/\d+ blocks", lines[-1]),
            "incomplete fsck")


def replay(args, info, folder):
    report = read(folder/"report.json")
    phases = "A" if args.shell_only else "AB"
    require(report["arch"] == args.arch and report["legacy"] is args.legacy
            and report.get("live", False) is args.live
            and report["scope"] == ("shell" if args.shell_only else "full")
            and report["source"] == info["initial_sha256"] and report["version"] == info["version"]
            and report["image"] == digest(args.image/"glenda.img")
            and report["manifest"] == digest(args.image/"boot.index")
            and set(report["phases"]) == set(phases) and report["status"] == "pass"
            and re.fullmatch("[0-9a-f]{32}", report["token"]) and 0 < report["port"] < 65536,
            "report identity or stage mismatch")
    verify_fs((folder/"initial.fsck").read_bytes())
    before = report["initial"]
    for phase in phases:
        steps = list(suite(phase, info, report["token"], report["port"], not args.shell_only, args.legacy, args.live))
        observed = inspect(folder/phase, phase, steps, args.arch, before, report["image"], report["manifest"],
                           args.disk.stat().st_size, args.legacy)
        require(observed == report["phases"][phase] and all(v == "pass" for v in observed["checks"].values()),
                "replay mismatch " + phase)
        verify_fs((folder/(phase+".fsck")).read_bytes())
        before = observed["after"]
    print(json.dumps(report, sort_keys=True))


def run(args):
    full = not args.shell_only
    require(full or not args.live, "--live requires a configured full test")
    info = validate(args.arch, args.disk, full)
    if args.replay:
        require(args.output is not None, "--replay requires --output")
        return replay(args, info, args.output)
    if args.output:
        folder = args.output.resolve()
        folder.mkdir(mode=0o700, parents=True, exist_ok=False)
    else:
        base = ROOT/"target/reports/debian"
        base.mkdir(mode=0o700, parents=True, exist_ok=True)
        folder = Path(tempfile.mkdtemp(prefix=args.arch+"-", dir=base))
    print(folder, flush=True)
    token = secrets.token_hex(16)
    report = dict(arch=args.arch, status="failed", scope="full" if full else "shell",
                  source=info["initial_sha256"], version=info["version"], token=token,
                  image=digest(args.image/"glenda.img"), manifest=digest(args.image/"boot.index"),
                  legacy=args.legacy, live=args.live, phases={})
    try:
        with tempfile.TemporaryDirectory(prefix="glenda-debian-") as tmp, network(token) as port:
            disk = Path(tmp)/"root.ext4"
            copy_layer(args.disk, disk)
            password = temporary_login(disk) if full else None
            check_fs(disk, folder/"initial.fsck")
            report.update(port=port, initial=digest(disk))
            before = report["initial"]
            for phase in ("AB" if full else "A"):
                steps = list(suite(phase, info, token, port, full, args.legacy, args.live))
                print("boot " + phase, flush=True)
                report["current"] = phase
                with Guest(args.arch, folder/phase, disk, args.image, cmd_builder=launch,
                           cmdline=cmdline(phase, args.legacy)) as guest:
                    if phase == "A":
                        boot_prompt(guest, "# ", 240)
                    else:
                        login(guest, password)
                    execute(guest, steps)
                    if phase == "A":
                        guest.send("exit 0")
                        guest.finish(timeout=360)
                    else:
                        poweroff(guest)
                check_fs(disk, folder/(phase+".fsck"))
                result = inspect(folder/phase, phase, steps, args.arch, before, report["image"],
                                 report["manifest"], args.disk.stat().st_size, args.legacy)
                report["phases"][phase] = result
                before = digest(disk)
                require(before == result["after"], "changed volume after shutdown")
                print(json.dumps(result["checks"]), flush=True)
            require(digest(args.disk) == report["source"], "source disk changed")
            require(all(v == "pass" for p in report["phases"].values() for v in p["checks"].values()),
                    "Debian checks failed")
            report.pop("current")
            report["status"] = "pass"
    except Exception as error:
        report["failure"] = str(error)
        if "current" in report:
            log = folder/report["current"]/"serial.log"
            if log.is_file():
                report["boot_issues"] = boot_issues(log.read_bytes())
                report["guest_errors"] = [line.decode("ascii", errors="replace") for line in
                    re.findall(rb"GLENDA:(?:BLOCK_ERROR|BOOT_ABORTED|FAIL|FAULT|STOP_FAILED) [^\r\n]{1,160}",
                               log.read_bytes())]
        raise
    finally:
        record(folder/"report.json", report)
    print(json.dumps(report, sort_keys=True))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=ARCH)
    parser.add_argument("--disk", type=Path, required=True, help="sealed system.ext4 with adjacent system/manifest.json")
    parser.add_argument("--image", type=Path, required=True, help="directory containing glenda.img and boot.index")
    parser.add_argument("--output", type=Path, help="new private report directory")
    parser.add_argument("--live", action="store_true", help="fetch and verify the selected InRelease from Debian over HTTPS")
    parser.add_argument("--replay", action="store_true", help="recheck an existing --output without booting")
    parser.add_argument("--shell-only", action="store_true", help="skip login, package installation and reboot")
    parser.add_argument("--legacy", action="store_true", help="for pre-command-line images such as net40")
    os.umask(0o077)
    try:
        run(parser.parse_args())
    except (OSError, ValueError, KeyError, RuntimeError, sp.SubprocessError) as exc:
        parser.exit(1, f"Debian validation failed: {exc}\n")
