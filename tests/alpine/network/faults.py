#!/usr/bin/env python3
"""Exercise N1 apk failures on non-promotable Glenda trial layers."""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
sys.path.insert(0, str(HERE.parents[2] / "tools/alpine"))
from console import Guest, IMAGE, TARGET, digest, recorded_command, require
from network.disks import prepare_layer
from volumes import Volume, new_directory

FILES = ("/usr/bin/file", "/usr/share/misc/magic.mgc", "/usr/lib/libmagic.so.1",
         "/usr/lib/libmagic.so.1.0.0")

CASES = ("interruption", "dependency", "saturated")
DB = "/lib/apk/db/installed"


def command(guest, text, status=0, timeout=90):
    guest.expect("/ # ", timeout=30)
    return guest.command(text, status=status, timeout=timeout)


def database(guest):
    _, output = command(guest, "sha256sum " + DB)
    match = re.search(r"([0-9a-f]{64})\s+" + DB, output)
    require(match, "missing guest database digest")
    return match.group(1)


def finish(guest):
    command(guest, "sync")
    guest.expect("/ # ")
    guest.send("exit 0")
    guest.finish()


def interrupt(guest, fixture):
    guest.expect("/ # ")
    guest.send("apk add file")
    guest.expect("Installing libmagic")
    deadline = time.monotonic() + 30
    while guest.receive(0.2):
        require(time.monotonic() < deadline, "did not interrupt QEMU")
    require(guest.proc.wait(timeout=10) == 137, "missing power interruption")
    return interrupted_transfer(guest.arch, fixture)


def interrupted_transfer(arch, fixture, *, restarted=False):
    events = [json.loads(line) for line in (fixture / "events.jsonl").read_text().splitlines()]
    if restarted:
        require([(e["kind"], e.get("code")) for e in events[-4:]] ==
                [("start", None), ("stop", 0)] * 2, "unexpected recovery mirror activity")
        events = events[:-4]
    partial = [e for e in events if e["kind"] == "transfer-paused"]
    require(len(partial) == 1 and 0 < partial[0]["sent"] < partial[0]["total"]
            and events[-3] == partial[0] and events[-2]["kind"] == "power-loss"
            and events[-1]["kind"] == "stop" and events[-1].get("code") == -9,
            "missing authenticated partial transfer and QEMU kill")
    manifest = json.loads((fixture / "manifest.json").read_text())
    name = "libmagic-5.48-r0.apk"
    event = partial[0]
    require(event["path"] == f"/main/{arch}/{name}" and
            event["sha256"] == manifest["packages"][name] and
            event["tls"] in ("TLSv1.2", "TLSv1.3"), "wrong interrupted transfer")
    return event


def space_error(case, result, output):
    require(type(result) is int and 0 < result < 256 and "No space left on device" in output,
            "apk failed without ENOSPC")
    if case == "dependency":
        require(re.search(r"ERROR: libmagic-[^\n]+failed to extract [^\n]+No space left on device",
                          output), "missing libmagic extraction failure")


def audit_space_error(case, status, directory):
    actual, body = recorded_command(directory, "apk add file", "/sbin/apk")
    require(actual == status, "apk exit status mismatch")
    space_error(case, actual, body)


def check(arch, case, directory, image=IMAGE, offline=True):
    """Return evidence for the denied trial. Never replace a trusted layer."""
    require(case in CASES, "unknown fault case")
    directory, image = Path(directory).absolute(), Path(image).absolute()
    new_directory(directory)
    fixture = directory / "mirror"
    subprocess.run([sys.executable, HERE / "fixture.py", "prepare", arch, fixture,
                    *(["--offline"] if offline else [])], check=True)
    # Keep the failed disk for an independent same-disk reboot and inspection.
    disk = directory / "quarantine.ext4"
    trace = directory / "glenda.trace"
    trace.write_bytes(b"all\n")
    layer = prepare_layer(arch, disk, fixture, {"/etc/glenda.trace": trace})
    with Volume(directory, arch, disk, layer) as volume:
        return exercise(arch, case, directory, image, fixture, disk, layer, volume)


def absent(guest):
    packages = {pkg: command(guest, "apk info -e " + pkg, 1)[0] for pkg in ("file", "libmagic")}
    files = {path: command(guest, "test -e " + path, 1)[0] for path in FILES}
    command(guest, "test -L /usr/lib/libmagic.so.1", 1)
    return dict(package_exit=packages, file_exit=files)


def exercise(arch, case, directory, image, fixture, disk, layer, volume):
    evidence = dict(case=case, arch=arch, admission="denied", baseline=layer["source"],
                    initial=layer["initial_sha256"], image=digest(image / "glenda.img"),
                    manifest=digest(image / "boot.index"), previous=volume.selected())
    require("GLENDA_N1_INTERRUPT" not in os.environ, "interruption controlled by this runner")
    try:
        if case == "interruption":
            os.environ["GLENDA_N1_INTERRUPT"] = "libmagic"
        with Guest(arch, directory / "attempt", disk, image, fixture, capture=True) as guest:
            evidence["initial_absence"] = absent(guest)
            evidence["original_db"] = database(guest)
            command(guest, "apk update")
            evidence["before_db"] = database(guest)
            require(evidence["before_db"] == evidence["original_db"], "apk update changed database")
            if case == "interruption":
                command(guest, "sync")
                evidence["interruption"] = interrupt(guest, fixture)
            else:
                count = 210 if case == "dependency" else 215
                result, output = command(guest, f"dd if=/dev/zero of=/var/tmp/full bs=1048576 count={count}",
                                         status=None, timeout=300)
                require(result == 0 if case == "dependency" else
                        result != 0 and "No space left on device" in output, "unexpected fill result")
                command(guest, "sync")
                command(guest, "df -k /")
                result, output = command(guest, "apk add file", status=None, timeout=180)
                space_error(case, result, output)
                evidence["apk_status"] = result
                finish(guest)
    finally:
        os.environ.pop("GLENDA_N1_INTERRUPT", None)
    evidence["before_restart"] = digest(disk)
    with Guest(arch, directory / "restart", disk, image, fixture, capture=True) as guest:
        evidence["after_db"] = database(guest)
        installed = {}
        for package in ("file", "libmagic"):
            status, _ = command(guest, "apk info -e " + package, status=None)
            require(status in (0, 1), "apk database could not be queried")
            installed[package] = status == 0
        evidence["installed"] = installed
        evidence["files"] = {}
        for path in FILES:
            status, _ = command(guest, "test -e " + path, status=None)
            require(status in (0, 1), "guest file query failed")
            evidence["files"][path] = status == 0
        if installed["file"]:
            evidence["file_status"], _ = command(guest, "file --version", status=None)
        finish(guest)
    launch = json.loads((directory / "restart/launch.json").read_text())
    require(launch["layer"] == evidence["before_restart"], "layer changed before restart")
    evidence["after_restart"] = digest(disk)
    evidence["publication"] = volume.reject()
    fsck = subprocess.run(["e2fsck", "-fn", disk], stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    (directory / "recovery.fsck.log").write_bytes(fsck.stdout)
    evidence["fsck"] = fsck.returncode
    evidence["unchanged"] = (evidence["before_db"] == evidence["after_db"]
                             and not any(installed.values()) and not any(evidence["files"].values()))
    (directory / "candidate.json").write_text(json.dumps(evidence, indent=2) + "\n")
    checkout = volume.checkout()
    with Guest(arch, directory / "last-good", checkout, image, fixture, capture=True) as guest:
        evidence["active_db"] = database(guest)
        require(evidence["active_db"] == evidence["original_db"], "active database changed")
        evidence["active_absence"] = absent(guest)
        command(guest, "test -e /var/tmp/full", 1)
        finish(guest)
    checkout.chmod(0o400)
    with (directory / "last-good/fsck.log").open("wb") as log:
        subprocess.run(["e2fsck", "-fn", checkout], stdout=log, stderr=subprocess.STDOUT, check=True)
    evidence["boots"] = {}
    for name, start, end, status in (
            ("attempt", evidence["initial"], evidence["before_restart"],
             137 if case == "interruption" else 0),
            ("restart", evidence["before_restart"], evidence["after_restart"], 0),
            ("last-good", evidence["previous"]["sha256"], digest(checkout), 0)):
        folder = directory / name
        launch = json.loads((folder / "launch.json").read_text())
        result = json.loads((folder / "result.json").read_text())
        require(launch["layer"] == start and launch["arch"] == arch and
                launch["image"] == evidence["image"] and launch["manifest"] == evidence["manifest"]
                and result["returncode"] == status and result["layer"] == end and
                result["serial"] == digest(folder / "serial.log"), "incorrect boot identity")
        if status == 0:
            console = (folder / "console.log").read_text()
            require(all(marker in console for marker in
                        ("GLENDA:JOURNAL status=0", "GLENDA:MOUNT root=2",
                         "GLENDA:FLUSH status=0", "GLENDA:ENVIRONMENT_REAPED")),
                    "guest mount, flush or shutdown failed")
        evidence["boots"][name] = dict(input_layer=start, result=result,
                                      wire=digest(folder / "wire.pcap"))
    require(digest(image / "glenda.img") == evidence["image"] and
            digest(image / "boot.index") == evidence["manifest"], "boot media changed")
    require(volume.selected() == evidence["previous"] and digest(disk) == evidence["after_restart"],
            "selected volume or quarantined disk changed")
    require(digest(TARGET / "alpine" / arch / "system.ext4") == evidence["baseline"],
            "trusted baseline changed")
    (directory / "failure.json").write_text(json.dumps(evidence, indent=2) + "\n")
    require(fsck.returncode == 0, "damaged filesystem after recovery")
    if case != "dependency":
        require(evidence["unchanged"], "unexpected package state on quarantined layer")
    return evidence


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=("aarch64", "riscv64", "x86_64", "loongarch64"))
    parser.add_argument("case", choices=CASES)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--image", type=Path, default=IMAGE)
    parser.add_argument("--offline", action="store_true")
    args = parser.parse_args()
    print(json.dumps(check(args.arch, args.case, args.directory, args.image, args.offline), indent=2))
