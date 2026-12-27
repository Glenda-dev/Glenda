#!/usr/bin/env python3
"""Exercise second-stage package configuration on a private Glenda layer."""
import argparse
from functools import partial
import json
import os
import re
import shutil
from pathlib import Path
import subprocess as sp
import sys

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT/"tests/alpine"))
from console import Guest, copy_layer, devices, digest, firmware, require


def memory(arch, size_mib):
    if size_mib == 4096:
        return 10240 if arch == "aarch64" else 8192
    return {512: 3072, 1024: 4096, 2048: 8192}[size_mib]


def command(arch, image, disk, directory, *, cpus=4):
    args = firmware(arch, image/"glenda.img", directory, cpus)
    ram = memory(arch, disk.stat().st_size >> 20)
    minimum = (ram + (1024 if ram == 10240 else 2048)) << 10
    available = int(Path("/proc/meminfo").read_text().split("MemAvailable:")[1].split()[0])
    require(available >= minimum, "insufficient available memory")
    args[args.index("-m")+1] = str(ram)
    return args + devices(arch, disk)


def needs_recovery(disk):
    # ext4 superblock at byte 1024, s_feature_incompat at byte 96.
    with disk.open("rb") as stream:
        stream.seek(1024 + 96)
        return bool(int.from_bytes(stream.read(4), "little") & 4)


def previous_layer(folder, info, recover):
    launch = json.loads((folder/"vm/launch.json").read_bytes())
    result = json.loads((folder/"vm/result.json").read_bytes())
    layer = folder/"working.ext4"
    require(launch["arch"] == info["arch"] and launch["layer"] == info["initial_sha256"]
            and (folder/"unpack.status").read_text().strip() == "0"
            and digest(layer) == result["layer"]
            and digest(folder/"vm/serial.log") == result["serial"], "invalid unpacked layer")
    if recover:
        raw = (folder/"vm/serial.log").read_bytes()
        require(result["returncode"] != 0 and needs_recovery(layer)
                and b"GLENDA:BLOCK_ERROR " in raw and b"GLENDA:FLUSH status=-" in raw,
                "missing interrupted journal evidence")
        info["journal_recovery"] = True
    else:
        require(result["returncode"] == 0 and not needs_recovery(layer), "unclean unpacked volume")
    sp.run(["e2fsck", "-fn", layer], check=True)
    info["unpacked_sha256"] = result["layer"]
    info["unpack_serial_sha256"] = result["serial"]
    return layer


def commands(resume):
    steps = [
        ("environment", "export HOME=/root PATH=/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C DEBIAN_FRONTEND=noninteractive"),
        ("identity", "uname -m && dpkg --print-architecture && dpkg --version"),
    ]
    if not resume:
        steps.append(("unpack", "dpkg --force-confold --force-depends --unpack /var/cache/glenda/debs/*.deb"))
    steps += [
        ("configure", "dpkg --force-confold --configure -a"),
        ("audit", "dpkg --audit >/tmp/audit && cat /tmp/audit && test ! -s /tmp/audit"),
        ("check", "apt-get check"),
    ]
    return steps


# systemd.postinst invokes provision.conf even without SSH credentials.
# rmdir checks emptiness atomically. Never traverse links or remove files.
SSH_CLEANUP = ('test -d /root && test ! -L /root && test ! -L /root/.ssh && '
               '{ test ! -e /root/.ssh || { test -d /root/.ssh && '
               'test "$(stat -c %u /root/.ssh)" = 0 && rmdir /root/.ssh; }; }')


def require_no_ssh(disk):
    result = sp.run(["debugfs", "-R", "stat /root/.ssh", disk], check=True,
                    capture_output=True, env=dict(os.environ, LC_ALL="C"))
    require(not result.stdout and result.stderr.strip().splitlines()[1:] ==
            [b"/root/.ssh: File not found by ext2_lookup"], "cannot confirm absent /root/.ssh")


def installed_packages(disk, info):
    status = sp.check_output(["debugfs", "-R", "cat /var/lib/dpkg/status", disk], text=True)
    installed = {}
    for paragraph in status.split("\n\n"):
        fields = dict(line.split(": ", 1) for line in paragraph.splitlines()
                      if not line.startswith(" ") and ": " in line)
        if fields.get("Status") == "install ok installed":
            installed[fields["Package"]] = fields["Version"]
    require(installed == info["packages"], "installed package mismatch")


def run(source, image, output, resume, recover, *, cpus=4):
    info = json.loads((source.parent/"system/manifest.json").read_bytes())
    require(info["stage"] == "guest" and digest(source) == info["initial_sha256"], "bad guest input")
    info.setdefault("size_mib", 4096)  # Original guest volumes predated the capacity field.
    require(source.stat().st_size == info["size_mib"] << 20, "wrong source capacity")
    require_no_ssh(source)
    info["ssh_template"] = "absent-v1"
    info["ram_mib"] = memory(info["arch"], info["size_mib"])
    output.mkdir(mode=0o700, parents=True, exist_ok=False)
    disk = output/"working.ext4"
    copy_layer(previous_layer(resume, info, recover) if resume else source, disk)
    steps = commands(resume)
    failed = []
    with Guest(info["arch"], output/"vm", disk, image=image, cmd_builder=partial(command, cpus=cpus)) as guest:
        guest.expect(b"# ", 240)
        for name, cmd in steps:
            print(name, flush=True)
            status, body = guest.command(cmd, timeout=1800, status=None)
            (output/(name+".log")).write_text(body)
            (output/(name+".status")).write_text(str(status)+"\n")
            print(name, status, flush=True)
            if status:
                failed.append(name)
                if name in ("environment", "identity"):
                    break
        if not failed:
            guest.command(SSH_CLEANUP)
            guest.command("unlink /usr/sbin/policy-rc.d")
        guest.command("sync", timeout=240)
        guest.send("exit 0")
        guest.finish(timeout=240)
    with (output/"fsck.log").open("wb") as log:
        sp.run(["e2fsck", "-fn", disk], stdout=log, stderr=sp.STDOUT, check=True)
    require(not failed, f"failed phases: {failed}")
    require(not needs_recovery(disk), "journal is still marked for recovery")
    raw = (output/"vm/serial.log").read_bytes()
    require(not re.search(rb"GLENDA:(?:FAIL|FAULT|DENIED|BLOCK_ERROR|FLUSH status=-)", raw)
            and b"GLENDA:JOURNAL status=0" in raw and b"GLENDA:MOUNT root=2" in raw
            and b"GLENDA:FLUSH status=0" in raw, "guest reported a failed operation")
    require_no_ssh(disk)
    installed_packages(disk, info)
    disk.chmod(0o400)
    outcome = json.loads((output/"vm/result.json").read_bytes())
    require(outcome["returncode"] == 0 and digest(disk) == outcome["layer"], "changed final volume")
    evidence = output/"system"
    evidence.mkdir()
    for name in ("InRelease", "packages.json", "files.jsonl", "manifest.json"):
        shutil.copyfile(source.parent/"system"/name, evidence/("source-"+name if name in
                        ("files.jsonl", "manifest.json") else name))
    shutil.copyfile(output/"fsck.log", evidence/"fsck.log")
    info.update(stage="configured", initial_sha256=outcome["layer"], source_sha256=info["initial_sha256"],
                source_files_sha256=info.pop("files_sha256"), serial_sha256=outcome["serial"])
    (evidence/"manifest.json").write_text(json.dumps(info, indent=2)+"\n")
    disk.rename(output/"system.ext4")
    print("verified", outcome["layer"])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("source", "image", "output"):
        parser.add_argument(name, type=Path)
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--recover", type=Path, help="interrupted unpacked layer with pending journal")
    modes.add_argument("--resume", type=Path, help="previous clean run with unpack exit 0")
    parser.add_argument("--cpus", type=int, choices=(1, 2, 4, 8), default=4)
    args = parser.parse_args()
    run(args.source.resolve(), args.image.resolve(), args.output.resolve(), args.resume or args.recover, bool(args.recover), cpus=args.cpus)
