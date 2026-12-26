#!/usr/bin/env python3
"""Verify Debian guest configuration from retained inputs without starting QEMU."""
import argparse
from hashlib import sha256
import json
from pathlib import Path
import re
import subprocess as sp

import prepare
import guest
from console import command_interval, digest, require


def read(file):
    return json.loads(file.read_bytes())


def signed_source(source, folder, cache):
    base = source.parent/"system"
    info = read(base/"manifest.json")
    deb, machine = prepare.TARGETS[info["arch"]]
    offline = argparse.Namespace(dest=cache, offline=True)
    index, release = prepare.index(offline, deb)
    require(info["machine"] == machine and info["debian_arch"] == deb
            and all(info[key] == value for key, value in release.items()), "release mismatch")
    packages = prepare.closure(index, deb, ("cron", "dropbear-bin", "hello"))
    prepare.download(offline, packages, deb)
    fixture = packages.pop("hello")
    require(info["stage"] == "guest" and packages == read(base/"packages.json")
            and info["packages"] == {k: r["Version"] for k, r in packages.items()}
            and info["fixture"] == dict(name="hello", version=fixture["Version"],
                                        path="/var/cache/glenda/hello.deb", filename=fixture["Filename"],
                                        sha256=fixture["SHA256"]), "package inputs mismatch")
    for name, key, final in (("InRelease", "release_sha256", "InRelease"),
                             ("packages.json", "packages_sha256", "packages.json"),
                             ("files.jsonl", "files_sha256", "source-files.jsonl")):
        require(digest(base/name) == info[key] == digest(folder/"system"/final), "changed " + name)
    require(info == read(folder/"system/source-manifest.json")
            and digest(source) == info["initial_sha256"], "source changed")
    return info


def check_commands(folder, raw, resume, clean=False):
    inputs = read(folder/"vm/input.json")
    steps = guest.commands(resume)
    if clean:
        steps.append((None, guest.SSH_CLEANUP))
    steps += [(None, "unlink /usr/sbin/policy-rc.d"), (None, "sync")]
    offsets = [row["offset"] for row in inputs]
    require(len(inputs) == len(steps)+1 and inputs[-1]["data"] == "exit 0\n"
            and offsets == sorted(set(offsets)) and 0 <= offsets[0] < offsets[-1] < len(raw),
            "wrong command boundaries")
    for row, (name, cmd) in zip(inputs[:-1], steps, strict=True):
        require(row["data"].startswith(cmd+"; printf "), "unexpected command order")
        _, exit_status = command_interval(inputs, raw, cmd)
        require(exit_status[1] == "0", "failed command " + cmd)
        if name:
            require((folder/(name+".status")).read_text() == "0\n", "changed status " + name)
    tail = raw[offsets[-1]:]
    require(b"GLENDA:FLUSH status=0" in tail and b"GLENDA:ENVIRONMENT_REAPED" in tail,
            "missing final flush or shutdown")


def replay(args):
    folder, image, source = args.output, args.image, args.source
    info = signed_source(source, folder, args.dest)
    size = info.setdefault("size_mib", 4096)
    ram = guest.memory(info["arch"], size)
    resume = args.resume or args.recover
    if resume:
        guest.previous_layer(resume, info, bool(args.recover))
        prior = (resume/"vm/serial.log").read_bytes()
        cmd = dict(guest.commands(False))["unpack"]
        _, status = command_interval(read(resume/"vm/input.json"), prior, cmd)
        require(status[1] == "0", "unpack failed")
    vm = folder/"vm"
    launch, outcome = read(vm/"launch.json"), read(vm/"result.json")
    raw = (vm/"serial.log").read_bytes()
    require(launch["arch"] == info["arch"] and launch["image"] == digest(image/"glenda.img")
            and launch["manifest"] == digest(image/"boot.index")
            and launch["layer"] == info.get("unpacked_sha256", info["initial_sha256"])
            and int(launch["command"][launch["command"].index("-m")+1]) == ram
            and outcome["returncode"] == 0 and outcome["serial"] == sha256(raw).hexdigest(),
            "boot identity or transcript changed")
    require(f"GLENDA:ROOT_DEVICE bytes={size << 20}".encode() in raw
            and raw.count(b"GLENDA:JOURNAL status=0") == raw.count(b"GLENDA:MOUNT root=2") == 1
            and not re.search(rb"GLENDA:(?:FAIL|FAULT|DENIED|BLOCK_ERROR|FLUSH status=-)", raw),
            "mount or flush failure")
    final = read(folder/"system/manifest.json")
    clean = "ssh_template" in final
    if clean:
        info["ssh_template"] = "absent-v1"
        guest.require_no_ssh(source)
        guest.require_no_ssh(folder/"system.ext4")
    check_commands(folder, raw, resume, clean)
    info.update(initial_sha256=outcome["layer"], source_sha256=info["initial_sha256"],
                source_files_sha256=info.pop("files_sha256"), stage="configured",
                serial_sha256=outcome["serial"], ram_mib=ram)
    if size == 4096:  # Legacy 4 GiB archives predate explicit size fields.
        final.setdefault("size_mib", size)
        final.setdefault("ram_mib", ram)
    disk = folder/"system.ext4"
    require(final == info and source.stat().st_size == disk.stat().st_size == size << 20
            and digest(disk) == info["initial_sha256"] and not guest.needs_recovery(disk),
            "changed final volume or manifest")
    require(digest(folder/"fsck.log") == digest(folder/"system/fsck.log"), "changed fsck evidence")
    sp.run(["e2fsck", "-fn", disk], check=True)
    guest.installed_packages(disk, info)
    payload = sp.check_output(["debugfs", "-R", "cat /var/cache/glenda/hello.deb", disk], stderr=sp.PIPE)
    require(sha256(payload).hexdigest() == info["fixture"]["sha256"], "changed installer fixture")
    print(info["arch"], "verified", len(info["packages"]), "packages", info["initial_sha256"])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("source", "image", "output"):
        parser.add_argument(name, type=Path)
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--resume", type=Path)
    modes.add_argument("--recover", type=Path)
    parser.add_argument("--dest", type=Path, default=prepare.DEST)
    replay(parser.parse_args())
