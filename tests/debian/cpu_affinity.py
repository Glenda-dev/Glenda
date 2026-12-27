#!/usr/bin/env python3
"""Check Debian glibc affinity, process and thread scheduling on a private copy.

python3 -B tests/debian/cpu_affinity.py x86_64 --disk PATH --image DIR --cpus 4 --output NEW
Repeat with --replay to check the hashes and raw serial records without a VM.
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import sys
import tempfile

sys.dont_write_bytecode = True
import check as c
from prepare_launch import private_copy

# This file runs inside the guest. A failed worker must also fail the parent.
PROBE = b"""import os
import sys
import threading

n = int(sys.argv[1])
wanted = set(range(n))
assert os.sched_getaffinity(0) == wanted
gate = threading.Barrier(max(4, n))
done = [False] * gate.parties

def worker(i):
    mask = {i % n}
    os.sched_setaffinity(0, mask)
    assert os.sched_getaffinity(0) == mask
    gate.wait(timeout=30)
    for _ in range(8):
        os.sched_yield()
        assert os.sched_getaffinity(0) == mask
    done[i] = True

threads = [threading.Thread(target=worker, args=(i,)) for i in range(len(done))]
for t in threads:
    t.start()
for t in threads:
    t.join()
assert all(done)
assert os.sched_getaffinity(0) == wanted
print('THREAD-AFFINITY-PASS')
"""


def steps(n):
    cpus = "0" if n == 1 else f"0-{n-1}"
    # util-linux prints adjacent pairs as two items, sysfs prints a range.
    affinity = r"(?:0,1|0-1)" if n == 2 else cpus
    ids = " ".join(map(str, range(n)))
    target = n // 2
    return [
        ("glibc", "getconf GNU_LIBC_VERSION", r"glibc 2\.\d+", 0),
        ("online", "cat /sys/devices/system/cpu/online", cpus, 0),
        ("cpuinfo", "sed -n 's/^processor[[:space:]]*:[[:space:]]*//p' /proc/cpuinfo | paste -sd' ' -",
         ids, 0),
        ("parent", "taskset -pc $$", rf"pid \d+.*list: {affinity}", 0),
        ("child", f"taskset -c {target} sh -c 'taskset -pc $$'", rf"pid \d+.*list: {target}", 0),
        ("threads", f"python3 /opt/smp.py {n}", "THREAD-AFFINITY-PASS", 0),
        ("loopback", "ip -4 address show lo", r"\s+inet 127\.0\.0\.1/8 .*", 0),
        ("mac", "ip link show eth0", r"\s+link/ether 52:54:00:12:34:56 .*", 0),
        ("route", "ip route", r"default via 10\.0\.2\.2 dev eth0\s*", 0),
        ("files", "mkdir /root/testd && (echo one > /root/testd/first & "
         "echo two > /root/testd/second & wait) && cat /root/testd/* | sort | paste -sd: -",
         "one:two", 0),
        ("sync", "sync", None, 0),
    ]


def run(args, *, probe=PROBE, plan=steps, observe=None):
    os.umask(0o077)
    out, n, arch = args.output, args.cpus, args.arch
    info = c.validate(arch, args.disk, True)
    size = args.disk.stat().st_size
    c.require(size in (256 << 20, 512 << 20), "use a configured 256 or 512 MiB root")
    folder = out / "boot"
    if args.replay:
        saved = c.read(out / "report.json")
        before = saved["initial"]
    else:
        out.mkdir(parents=True, mode=0o700)
        with tempfile.TemporaryDirectory() as tmp:
            disk = Path(tmp) / "private.ext4"
            c.copy_layer(args.disk, disk)
            private_copy(disk)
            c.replace(disk, "/opt/smp.py", probe, "644", 0, exists=False)
            c.check_fs(disk, out / "before.fsck")
            before = c.digest(disk)

            def command(isa, image, volume, directory):
                return c.qemu_command(isa, image, volume, directory, memory_mib=2048,
                                      persist=True, cpus=n)

            with c.Guest(arch, folder, disk, args.image, cmd_builder=command,
                         cmdline=c.cmdline("A", False)) as guest:
                c.boot_prompt(guest, "# ", 120)
                c.execute(guest, plan(n))
                guest.send("exit 0")
                guest.finish(timeout=120)
            c.check_fs(disk, out / "after.fsck")
            c.require(c.digest(disk) == c.read(folder / "result.json")["layer"], "volume mismatch")
        c.require(c.digest(args.disk) == info["initial_sha256"], "source changed")
    for stage in ("before", "after"):
        c.verify_fs((out / (stage + ".fsck")).read_bytes())
    image = c.digest(args.image / "glenda.img")
    manifest = c.digest(args.image / "boot.index")
    evidence = c.inspect(folder, "A", plan(n), arch, before, image, manifest,
                         size, False, ram_mib=2048)
    c.require(all(v == "pass" for v in evidence["checks"].values()), str(evidence["checks"]))
    cmd = c.read(folder / "launch.json")["command"]
    c.require(cmd.count("-smp") == 1 and cmd[cmd.index("-smp")+1] == str(n), "wrong -smp")
    lines = c.clean((folder / "serial.log").read_bytes()).decode(errors="replace").splitlines()
    roots = [s for s in lines if s.startswith("root=")]
    online = [s for s in lines if s.startswith("online=")]
    c.require(len(roots) == 1 and roots[0].endswith(f" cpus={n}") and
              len(online) == int(n > 1) and
              (not online or re.fullmatch(rf"online={n} boot_hwid=\d+", online[0])),
              "boot CPU mismatch")
    for prefix, value in (("DISPATCH_SET", f"cpus={n} first=0 offline=256"),
                          ("CPU_RETIRED", f"count={n}")):
        key = f"GLENDA:{prefix} "
        c.require([s for s in lines if s.startswith(key)] == [key + value], "bad " + prefix)
    report = dict(arch=arch, cpus=n, memory_mib=2048, source=info["initial_sha256"],
                  initial=before, image=image, manifest=manifest, probe=hashlib.sha256(probe).hexdigest(),
                  evidence=evidence)
    if observe is not None:
        report["batch"] = observe(folder, n)
    if args.replay:
        c.require(saved == report, "report mismatch")
    else:
        (out / "report.json").write_text(json.dumps(report, indent=2) + "\n")
    print("PASS", arch, n)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=c.ARCH)
    parser.add_argument("--cpus", choices=(1, 2, 4, 8), type=int, default=4)
    for option in ("disk", "image", "output"):
        parser.add_argument("--" + option, type=Path, required=True)
    parser.add_argument("--replay", action="store_true")
    run(parser.parse_args())
