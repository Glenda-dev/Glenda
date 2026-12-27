#!/usr/bin/env python3
"""Drive the two Alpine boot gates on one writable Glenda root disk."""
import argparse
from collections import Counter
import json
from pathlib import Path
import re
import secrets
import subprocess
import sys

sys.dont_write_bytecode = True
from console import Guest, TARGET, IMAGE, TRACE, digest, login_reader, recorded_command, require
from network.disks import prepare_layer

PROBE = "/usr/local/bin/probe"
IDENTITY = r"^GLENDA:PROBE inode=(\d+) old=(\d+) links=2 size=(\d+) blocks=(\d+)$"
PROGRAM = re.compile(rb"GLENDA:IMAGE slot=(\d+) pid=(\d+) kind=(\d+) path=([^\s]+) detail=([^\r\n]*)\r?\n")


def read(path):
    return json.loads(path.read_text())


def record(path, value):
    path.write_text(json.dumps(value, indent=2) + "\n")


def find(pattern, data):
    match = re.search(pattern, data, re.M)
    require(match, f"missing expected guest output {pattern!r}")
    return match


def command(guest, cmd, expected=None, status=0):
    _, output = guest.command(cmd, timeout=100, status=status)
    if expected:
        find(expected, output)
    return output


def info(guest, uid):
    text = command(guest, PROBE + " info", r"^GLENDA:PROBE PASS info$")
    fields = find(r"^GLENDA:PROBE pid=(\d+) ppid=(\d+) sid=(\d+) pgid=(\d+) lflag=([a-f0-9]+) self=(\d+)$", text)
    pid, parent, session, group, flags, self_id = fields.groups()
    terminal = find(r"^GLENDA:PROBE fg=(\d+) uid=(\d+) euid=(\d+) gid=(\d+)$", text)
    fg, real, effective, gid = map(int, terminal.groups())
    require(pid == self_id == group and int(group) == fg and int(pid) > 1,
            "invalid /proc/self or controlling terminal")
    require(real == effective == gid == uid and int(flags, 16) & 11 == 11,
            "wrong credentials, canonical mode, ISIG or ECHO")
    return dict(pid=int(pid), ppid=int(parent), sid=int(session), pgid=fg,
                flags=flags, uid=real, euid=effective, gid=gid)


def trace(data):
    for match in TRACE.finditer(data):
        slot, op, a, b, c = match.groups()
        yield (int(slot), int(op), int(a, 16), int(b, 16), int(c, 16))


def boot(arch, directory, program):
    data = (directory / "serial.log").read_bytes()
    require(all(message in data for message in
                (b"GLENDA:PARTITION epoch=", b"GLENDA:DEVICE role=6 virtio=2 version=2",
                 b"GLENDA:DEVICE role=19 virtio=1 version=2", b"GLENDA:ROOT_AUTHORIZED epoch=",
                 b"GLENDA:MEMORY_RETURNED bytes=132120576",
                 b"GLENDA:MOUNT root=2", b"GLENDA:JOURNAL status=0",
                 b"GLENDA:FLUSH status=0", b"GLENDA:ENVIRONMENT_REAPED")),
            "incomplete firmware, storage or supervisor evidence")
    require(not re.search(rb"GLENDA:(?:FAIL|FAULT|EXCEPTION|BLOCK_ERROR|DENIED|PROBE FAIL)", data),
            "unexpected guest error")
    images = [(int(pid), int(kind), path.decode(), detail.decode())
              for _, pid, kind, path, detail in PROGRAM.findall(data)]
    interp = f"/lib/ld-musl-{arch}.so.1"
    require(images[:2] == [(1, 2, interp, ""), (1, 0, program, "")], "wrong PID 1 or PT_INTERP")
    events = list(trace(data))
    primary = [(n,a,b,c) for slot,n,a,b,c in events if slot == 1]
    require(primary, "missing trace")
    aux = {a:b for n,a,b,c in primary if n == 1020}
    # Count initial stack facts, not a shell's recollection of its own exec.
    entry, loader, sp = next((a,b,c) for n,a,b,c in primary if n == 1001)
    phdr, nph, base = next((a,b,c) for n,a,b,c in primary if n == 1002)
    first, pc, tls = next((a,b,c) for n,a,b,c in primary if n == 1000)
    if arch == "x86_64":
        # musl establishes the initial thread pointer through its first syscall.
        num, operation, base_fs, rc = next(row for row in primary if row[0] < 1000)
        require(first == num == 158 and operation == 0x1002 and rc == 0
                and tls == 0 and 0 < base_fs < 1 << 47, "missing initial ARCH_SET_FS")
        tls = base_fs
    require(all((entry,loader,sp,phdr,nph,base,pc,tls)) and sp % 16 == 0 and
            first == next(n for n,a,b,c in primary if n < 1000) and
            all(aux.get(k) == v for k,v in ((3,phdr),(4,56),(5,nph),(6,4096),(7,base),(9,entry)))
            and aux.get(25,0) > sp and aux.get(31,0) > sp, "invalid ELF, auxv, TLS or first trap")
    exits = {a:b for _,n,a,b,c in events if n == 1003}
    require(exits.get(1) == 0, "missing successful PID 1 exit")
    counts = Counter(n for _,n,a,b,c in events if n < 1000)
    missing = Counter(n for _,n,a,b,c in events if n < 1000 and c == 2**64-38)
    summary = dict(pid1=program, interpreter=interp, entry=entry, loader=loader, sp=sp,
                   auxv=aux, tls=tls, pc=pc, first_syscall=first,
                   syscalls=dict(sorted(counts.items())), enosys=dict(sorted(missing.items())),
                   exit_status=exits[1], cow=int(find(rb"GLENDA:USER_COW faults=(\d+)",data)[1]))
    record(directory / "syscalls.json", summary)
    require(not missing, f"unimplemented calls {missing} in {directory}")
    return summary, images, events, exits


def filesystem(disk, name):
    status = subprocess.run(["e2fsck", "-fn", disk], stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT)
    (disk.parent / name).write_bytes(status.stdout)
    status.check_returncode()
    return digest(disk)


PRESET = {"/proc": "proc", "/sys": "sysfs", "/dev": "devtmpfs",
          "/dev/pts": "devpts", "/run": "tmpfs"}


def mount_snapshot(directory, baseline=None):
    status, output = recorded_command(directory, "cat /proc/mounts", "/bin/cat")
    require(status == 0, "mount table command failed")
    rows = []
    for line in output.splitlines():
        if not line or line.startswith("GLENDA:"):
            continue
        fields = line.split()
        require(len(fields) == 6 and fields[1].startswith("/") and
                all(x.isdecimal() for x in fields[4:]), "invalid mount row")
        rows.append(line)
    mounts, options = {}, {}
    for row in rows:
        _, path, fs, flags, _, _ = row.split()
        require(path not in mounts, "duplicate mount target " + path)
        mounts[path], options[path] = fs, flags
    for path, fs in {"/": "ext4", **PRESET}.items():
        require(mounts.get(path) == fs, "mount view mismatch at " + path)
    # Initial namespace policy comes from unix-files/guest/mounts.go.
    # A and B are separate boots. Neither snapshot identifies a mount caller.
    views = {}
    for path in PRESET:
        view = dict(initial_source="preset", options=options[path])
        if baseline is not None:
            view["options_differ_from_A"] = options[path] != baseline["views"][path]["options"]
        views[path] = view
    return dict(mounts=mounts, mount_evidence=dict(rows=rows, views=views))


def check_mounts(report, directory):
    baseline = None
    for stage in ("A", "B"):
        snapshot = mount_snapshot(directory / stage, baseline)
        gate = report[stage + "1"]
        require(all(gate.get(k) == v for k, v in snapshot.items()),
                stage + " mount evidence differs from serial")
        baseline = snapshot["mount_evidence"]


def shell(guest, token):
    guest.expect("/ # ")
    command(guest, "echo SHELL-$$", r"^SHELL-1$")
    command(guest, "test -t 0 && test -t 1 && test -t 2")
    command(guest, "read -r name < /proc/self/status && echo SELF-$name", r"^SELF-Name:\s+sh$")
    command(guest, "cat /proc/mounts")
    state = info(guest, 0)
    require(state["ppid"] == state["sid"] == 1, "not a child of PID 1")
    command(guest, f"echo alpha-{token} | tr a-z A-Z > /var/tmp/pipeline")
    command(guest, f"echo omega-{token} >> /var/tmp/pipeline")
    pipeline(guest, token)
    command(guest, "sh -c 'exit 37'", status=37)
    # ash ignores TERM while it creates the job. Wait for the child to
    # install its own disposition and actually block before signalling it.
    guest.send("sleep 30 & j=$!")
    guest.expect("path=/bin/sleep detail=", 15)
    guest.expect("a=1013 b=0x23 " if guest.arch == "x86_64" else "a=1013 b=0x65 ", 15)
    command(guest, 'kill -TERM "$j"; wait "$j"', status=143)
    unix = command(guest, f"{PROBE} unix {token}", rf"^GLENDA:PROBE PASS unix {token}$")
    short = int(find(r"^GLENDA:PROBE EINTR short-write=(\d+)$", unix)[1])
    require(0 < short < 131072, "short write not observed")
    identity = probe_volume(guest, "store", token)
    # The guest selects init for the next boot. The host never edits the
    # layer between A and B, even to select the next program.
    command(guest, "echo init > /etc/glenda.boot && sync")
    guest.send("exit 0")
    guest.finish()
    return state, short, identity


def pipeline(guest, token):
    command(guest, "cat /var/tmp/pipeline", rf"^ALPHA-{token.upper()}\nomega-{token}$")


def probe_volume(guest, action, token):
    data = command(guest, f"{PROBE} {action} {token}", rf"^GLENDA:PROBE PASS {action} {token}$")
    inode, old, size, blocks = map(int, find(IDENTITY, data).groups())
    require(inode != old and 0 < blocks*512 < size and size == 1048576+123+len(token),
            "sparse file or replacement mismatch")
    return dict(inode=inode, replaced=old, size=size, blocks=blocks, links=2)


def session(guest, user, uid):
    guest.login(user)
    command(guest, "id", rf"^uid={uid}\({user}\) gid={uid}\({user}\)")
    command(guest, "tty", r"^/dev/ttyS0$")
    details = info(guest, uid)
    pid = int(find(r"^SESSION-(\d+)$", command(guest, "echo SESSION-$$"))[1])
    require(pid == details["ppid"] and pid > details["sid"] > 1, "invalid login session")
    return details


def check_login_inputs(directory, sessions, arch=None):
    """Replay each terminal transition strictly before the redacted input."""
    inputs = read(directory/"input.json")
    data = (directory/"serial.log").read_bytes()

    def images(lo, hi, path):
        return [(int(m[1]), int(m[2])) for m in PROGRAM.finditer(data, lo, hi)
                if m[3] == b"0" and m[4] == path and not m[5]]

    positions = [i for i, row in enumerate(inputs) if row["data"] == "[login credential]"]
    require(len(positions) == 2, "unexpected credential count")
    previous = 0
    seen = set()
    for i, name, key in zip(positions, ("glenda", "root"), ("user", "root"), strict=True):
        require(i > 0 and inputs[i-1]["data"] == name+"\n", "credential without account")
        start, end = inputs[i-1]["offset"], inputs[i]["offset"]
        sid = sessions[key]["sid"]
        require(type(sid) is int and sid > 1 and sid not in seen, "invalid or repeated login session")
        require(type(start) is int and type(end) is int and previous <= start < end <= len(data)
                and login_reader(data[start:end], arch) == sid, "login read or session mismatch")
        # The same getty must have exec'd login, even if a later user
        # reuses the task slot. Never search outside this input interval.
        getty = images(previous, start, b"/sbin/getty")
        login = images(start, end, b"/bin/login")
        require(len(getty) == 1 and getty == login and login[0][1] == sid,
                "missing getty or login session identity")
        previous = end
        seen.add(sid)


def services(guest):
    def running():
        command(guest, "rc-service crond status", r"status: started")
        pid = int(find(r"^(\d+)$", command(guest, "cat /run/crond.pid"))[1])
        command(guest, f"kill -0 {pid}")
        ps = command(guest, "ps -o pid,ppid,user,comm", rf"^\s*{pid}\s+1\s+root\s+crond\s*$")
        find(r"^\s*1\s+0\s+root\s+init\s*$", ps)
        return pid

    initial = running()
    command(guest, "rc-service crond stop", r"Stopping .*crond")
    command(guest, "rc-service crond status", r"status: stopped", status=3)
    command(guest, f"kill -0 {initial}", status=1)
    command(guest, "rc-service crond start", r"Starting .*crond")
    started = running()
    cmd = command(guest, "rc-service crond restart", r"Stopping .*crond")
    find(r"Starting .*crond", cmd)
    restarted = running()
    command(guest, f"kill -0 {started}", status=1)
    require(len({initial, started, restarted}) == 3, "crond did not restart")
    return dict(initial=initial, stopped_status=3, started=started, restarted=restarted)


def initialize(guest, token, identity):
    user = session(guest, "glenda", 1000)
    echo = guest.echo_probe()
    command(guest, "cat /etc/shadow >/dev/null", "Permission denied", status=1)
    tty = command(guest, "stty -a", r"\bisig icanon .*\becho ")
    require("intr = ^C" in tty, "unexpected VINTR")
    guest.send("sleep 30")
    # Match an actual blocked nanosleep. Sending Ctrl-C at command echo
    # would race the shell's tcsetpgrp and could interrupt the wrong task.
    guest.expect("a=1013 b=0x23 " if guest.arch == "x86_64" else "a=1013 b=0x65 ", 15)
    guest.send(b"\x03")
    guest.expect("~$ ", 10)
    command(guest, "echo INTERRUPT-$?", r"^INTERRUPT-130$")
    guest.send("exit")
    root = session(guest, "root", 0)
    require(root["sid"] != user["sid"], "login reused a previous session")
    require(probe_volume(guest, "check", token) == identity, "persistent inode changed")
    pipeline(guest, token)
    views = command(guest, "cat /proc/mounts")
    mounts = {m[0]:m[1] for m in re.findall(r"^\S+ (/[\w/]*) (\w+) [^\n]+$", views, re.M)}
    for path, fs in (("/", "ext4"), ("/proc","proc"), ("/sys","sysfs"),
                     ("/dev","devtmpfs"), ("/dev/pts","devpts"), ("/run","tmpfs")):
        require(mounts.get(path) == fs, "mount view mismatch at " + path)
    status = command(guest, "rc-status -a")
    for level in ("sysinit", "boot", "default"):
        find(r"^Runlevel: " + level + "$", status)
    services_up = re.findall(r"^ (\S+)\s+\[\s+started\s+\]", status, re.M)
    require({"devfs","sysfs","procfs","osclock","root","syslog","crond","localmount",
             "bootmisc","hostname","fsck","modules"} <= set(services_up), "missing OpenRC services")
    service = services(guest)
    command(guest, "sync")
    guest.send("poweroff")
    guest.finish(timeout=160)
    return dict(mounts=mounts, started=services_up), dict(user=user, root=root, service=service,
                                                        echoed=echo, interrupt=130, tty="/dev/ttyS0")


def check_missing_root(serial):
    events = re.findall(rb"^GLENDA:(?:PARTITION|DEVICE|MANAGEMENT|BOOT_ABORTED|FAIL)[^\r\n]*",
                        serial, re.M)
    start = re.fullmatch(rb"GLENDA:PARTITION epoch=([1-9]\d*) roles=0x[0-9a-f]+",
                         events[0] if events else b"")
    require(start and events[1:] == [b"GLENDA:DEVICE role=6 virtio=0 version=2",
                                    b"GLENDA:MANAGEMENT op=2 status=-19",
                                    b"GLENDA:BOOT_ABORTED epoch=" + start[1] + b" bytes=132120576",
                                    b"GLENDA:FAIL root device unavailable"]
            and not re.search(rb"GLENDA:(MOUNT|JOURNAL|ROOT_AUTHORIZED|IMAGE|ENVIRONMENT_REAPED|"
                              rb"MEMORY_RETURNED|STOP_FAILED|BLOCK_ERROR|EXCEPTION|FAULT|DENIED)", serial),
            "rootless boot advanced or failed for an unrelated reason")


def missing_root(arch, directory, image, *, cpus=4):
    with Guest(arch, directory, None, image, cpus=cpus) as guest:
        guest.expect(b"GLENDA:FAIL root device unavailable", expect_failure=True)
        guest.shutdown()
    check_missing_root(bytes(guest.serial))
    return "root device unavailable"


def required_calls(arch):
    # pipe(2), read, write, kill, rt_sigreturn, fork or clone, execve, wait4
    if arch == "x86_64":
        return (22, 0, 1, 62, 15, 57, 59, 61)
    return (59, 63, 64, 129, 139, 220, 221, 260)


def check(arch, directory, image=IMAGE, offline=True, *, cpus=4):
    del offline
    directory = directory.resolve()
    directory.mkdir(mode=0o700, parents=True, exist_ok=False)
    disk = directory / "root.ext4"
    trace_file = directory / "trace"
    trace_file.write_bytes(b"all\n")
    layer = prepare_layer(arch, disk, None, {"/etc/glenda.trace":trace_file})
    token = secrets.token_hex(12)
    report = dict(arch=arch, image=digest(image / "glenda.img"), manifest=digest(image / "boot.index"),
                  layer=layer, token=token)
    with Guest(arch, directory/"A", disk, image, cpus=cpus) as guest:
        state, short, identity = shell(guest, token)
    a, images, events, exits = boot(arch, directory/"A", "/bin/sh")
    if arch == "riscv64":
        require(a["syscalls"].get(258,0) >= 4 and a["syscalls"].get(259,0),
                "missing RISC-V CPU discovery and I-cache checks")
    require(a["cow"] > 0 and all(n in a["syscalls"] for n in required_calls(arch)),
            "missing Unix trap, signal return or CoW")
    require(any(n == 1011 and b == 37<<8 for _,n,a1,b,c in events)
            and any(n == 1011 and b == 15 for _,n,a1,b,c in events)
            and any(n == 1012 and a1 == 14 for _,n,a1,b,c in events),
            "missing wait statuses or signal interruption")
    after_a = filesystem(disk, "after-A.fsck.log")
    require(after_a != layer["initial_sha256"] and after_a == read(directory/"A/result.json")["layer"],
            "disk was not changed by first boot")
    report["A1"] = dict(boot=a, child=state, **mount_snapshot(directory/"A"))
    report["A2"] = dict(wait=[37,143], interrupted_read=True, short_write=short)
    report["A3"] = dict(file=identity, after=after_a)
    record(directory/"A/gates.json",report)
    with Guest(arch, directory/"B", disk, image, cpus=cpus, cmdline="glenda.log=audit") as guest:
        require(read(directory/"B/launch.json")["layer"] == after_a, "reboot on wrong root")
        b1, b2 = initialize(guest, token, identity)
    b, images, events, exits = boot(arch, directory/"B", "/sbin/init")
    stages = [(pid,name) for pid,kind,path,name in images if kind == 1 and path == "/sbin/openrc"
              and name in ("sysinit","boot","default","shutdown")]
    require([name for _,name in stages] == ["sysinit","boot","default","shutdown"]
            and all(exits.get(pid) == 0 for pid,_ in stages), f"OpenRC stage failure: {stages}")
    console = (directory / "B/console.log").read_bytes()
    errors = re.findall(rb"^.*(?:\[\s*!!\s*\]|\bERROR\b|\bfailed\b|\bWARNING\b).*$",console,re.M)
    require(not errors, "OpenRC errors, inspect B/console.log")
    check_login_inputs(directory/"B", b2, arch)
    snapshot = mount_snapshot(directory/"B", report["A1"]["mount_evidence"])
    require(b1["mounts"] == snapshot["mounts"], "B mount table changed in serial")
    b1.update(mount_evidence=snapshot["mount_evidence"], boot=b, runlevels={name:dict(pid=pid, status=exits[pid]) for pid,name in stages},
              failures=[], after=filesystem(disk,"after-B.fsck.log"))
    report.update(B1=b1, B2=b2, missing_root=missing_root(arch, directory/"missing", image, cpus=cpus))
    require(digest(TARGET / "alpine" / arch / "system.ext4") == layer["source"],
            "changed original root")
    for stage in ("A","B","missing"):
        launch = read(directory/stage/"launch.json")
        require(all(launch[k] == report[k] for k in ("image","manifest")), "image changed")
    report["status"] = "pass"
    record(directory/"system.json",report)
    disk.unlink()
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=("aarch64","riscv64","x86_64","loongarch64"))
    parser.add_argument("directory", type=Path)
    parser.add_argument("--image", type=Path, default=IMAGE)
    parser.add_argument("--cpus", type=int, choices=(1, 2, 4, 8), default=4)
    args = parser.parse_args()
    check(args.arch, args.directory, args.image.resolve(), cpus=args.cpus)
    print(args.arch, "A1 A2 A3 B1 B2 PASS", args.directory/"system.json")
