#!/usr/bin/env python3
"""Verify a private capture, reporting only content identities and observed checks."""
import argparse
import gzip
from hashlib import sha256
import io
import json
from pathlib import Path
import re
import tarfile

from archive import (ARCHES, COMPRESS, CREATE, DEFAULT_IMAGE_SHA256, PACKAGES, REJECT,
                     RESTORE, add_image_option, payload)
from console import TRACE, clean, command_interval, digest, recorded_command, require


def inspect_archive(path):
    # Never extract an untrusted tar onto the host.
    with gzip.open(path) as stream:
        raw = stream.read(3 << 20)
        require(len(raw) < 3 << 20, "unexpected archive size")
    with tarfile.open(fileobj=io.BytesIO(raw), mode="r:") as tar:
        data, alias, link, note, empty = tar.getmembers()
        require([m.name for m in (data, alias, link, note, empty)] == [
            "sample/data.bin", "sample/alias", "sample/current", "sample/说明 file.txt", "sample/empty"],
            "member order or name")
        require(data.isfile() and data.mode == 0o640 and data.mtime == 1700000000
                and tar.extractfile(data).read() == payload(), "data mismatch")
        require(alias.islnk() and alias.linkname == data.name and link.issym()
                and link.linkname == "data.bin" and empty.isdir(), "link or directory")
        require(note.isfile() and tar.extractfile(note).read() == b"Glenda archive\n", "note")
    return sha256(raw).hexdigest()


def check(root, arch, expected_image):
    folder = root / arch
    report = json.loads((folder / "report.json").read_bytes())
    # The original sample only recorded product hashes in both launch files.
    # Always check both launches against the independent command-line pin.
    if "image" in report or "manifest" in report or expected_image != DEFAULT_IMAGE_SHA256:
        require(report.get("image") == expected_image and "manifest" in report, "product identity")
    require(report["arch"] == arch and len(report["layers"]) == 3, "arch or layer count")
    for value in (report["source"], report["index"], *report["layers"]):
        require(re.fullmatch("[a-f0-9]{64}", value), "malformed hash")
    require(set(report["versions"]) == set(PACKAGES), "unexpected packages")
    for i, name in enumerate(("install", "reboot")):
        boot = folder / name
        launch = json.loads((boot / "launch.json").read_bytes())
        result = json.loads((boot / "result.json").read_bytes())
        raw = (boot / "serial.log").read_bytes()
        inputs = json.loads((boot / "input.json").read_bytes())
        require(launch["arch"] == arch and launch["image"] == expected_image and launch["layer"] == report["layers"][i]
                and result["layer"] == report["layers"][i+1] and result["returncode"] == 0
                and result["serial"] == sha256(raw).hexdigest(), "boot chain")
        if i == 0:
            manifest = launch["manifest"]
        require(launch["manifest"] == manifest == report.get("manifest", manifest)
                and re.fullmatch("[a-f0-9]{64}", manifest),
                "manifest changed")
        detected, status = command_interval(inputs, raw, "uname -m")
        require(status[1] == "0" and arch in detected.splitlines(), "wrong ISA")
        require(b"GLENDA:FLUSH status=0" in raw and b"GLENDA:ENVIRONMENT_REAPED" in raw
                and not re.search(rb"GLENDA:(FAIL|DENIED|BLOCK_ERROR)", raw), "shutdown")
        fsck = (boot / "fsck.log").read_bytes()
        require(b"Pass 5:" in fsck and b" files" in fsck and b"ERROR" not in fsck, "fsck")
        if i == 0:
            text = clean(raw).decode(errors="replace")
            for app, version in report["versions"].items():
                require(re.fullmatch(r"[a-z0-9_.+-]+", version)
                        and f"Installing {app} ({version})" in text, "unverified package")
            signed, status = command_interval(inputs, raw, "apk verify /var/cache/apk/APKINDEX.*.tar.gz")
            match = re.search(r"^(/var/cache/apk/APKINDEX\.[a-f0-9]+\.tar\.gz): OK$", signed, re.M)
            require(match and status[1] == "0", "signed index")
            check_hash, status = command_interval(inputs, raw, "sha256sum " + match[1])
            require(status[1] == "0" and report["index"] in check_hash, "index hash")
            created, status = command_interval(inputs, raw, CREATE)
            require(status[1] == "0" and "(GNU tar)" in created and "archive-created" in created.splitlines()
                    and created.count("path=/bin/tar ") == 2, "tar")
            require(recorded_command(boot, COMPRESS, "/usr/bin/pigz")[0] == 0, "pigz")
            j, = (j for j, item in enumerate(inputs) if item["data"].startswith(COMPRESS + ";"))
            interval = raw[inputs[j]["offset"]:inputs[j+1]["offset"]]
            clone = 56 if arch == "x86_64" else 220
            tids = {int(e[5], 16) for e in TRACE.finditer(interval)
                    if int(e[2]) == clone and int(e[3], 16) & 0x10000 and 0 < int(e[5], 16) < 2**31}
            require(len(tids) >= 2, "no evidence of multiple threads")
            rc, output = recorded_command(boot, REJECT, "/usr/bin/pigz")
            require(rc == 1 and "incomplete" in output.lower(), "truncated archive")
        else:
            restored, status = command_interval(inputs, raw, RESTORE)
            require(status[1] == "0" and "archive-restored" in restored.splitlines()
                    and restored.count("path=/usr/bin/pigz ") == 2
                    and restored.count("path=/bin/tar ") == 1 and "path=/bin/ls " in restored
                    and sha256(payload()).hexdigest() + "  sample/data.bin" in restored, "restore")
    path = folder / "copy.tar.gz"
    return dict(manifest=manifest, base=report["source"], layers=report["layers"], index=report["index"],
                packages=report["versions"], threads_created=len(tids), truncated_exit=rc,
                gzip=digest(path), tar=inspect_archive(path), archive_bytes=path.stat().st_size, fsck=2)


def summary(root, expected_image):
    runs = {a: check(root, a, expected_image) for a in ARCHES}
    require(len({h for row in runs.values() for h in row["layers"]}) == 9, "duplicate disk")
    require(len({row["manifest"] for row in runs.values()}) == 1, "different manifest")
    require(len({row["tar"] for row in runs.values()}) == 1, "different tar contents")
    return dict(image=expected_image, payload_sha256=sha256(payload()).hexdigest(), bytes=len(payload()), runs=runs)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    add_image_option(parser)
    args = parser.parse_args()
    print(json.dumps(summary(args.root, args.image_sha256), indent=2))
