#!/usr/bin/env python3
"""Build a dedicated raw Alpine ext4 test disk without mounting or executing it."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile

from mirrors import download_url

TARGETS = {
    "loongarch64": (258, 3415246, "b4f082b6427563d40c51a951f3125371d3d1d6b89468e88009061bcb5500a3ac"),
    "x86_64": (62, 3722961, "b1382140c8e6c1b83d2aa7a1e2f1ea96d049110e9e75f79ea64af63ec0fa5a53"),
    "aarch64": (183, 4048131, "ec3045bc27d4fdb0a6f4405f7f8a71058477832225c03f853f062e949d442964"),
    "riscv64": (243, 3469762, "a063c755016f21902d3fee36674737e9dffd2008b610eeefe59221512c93cd72"),
}
KEY = "0482D84022F52DF1C4E7CD43293ACD0907D9495A"
VERSION = "3.25.1"
DEFAULT = Path(__file__).resolve().parents[2] / "target/alpine"


def require(condition, message):
    if not condition:
        raise ValueError(message)


def sha(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def run(*cmd, **kwargs):
    result = subprocess.run(cmd, stdout=subprocess.PIPE, env=dict(os.environ, LC_ALL="C"), **kwargs)
    result.check_returncode()
    return result.stdout


def sources(arch, dest, offline):
    machine, size, digest = TARGETS[arch]
    name = f"alpine-minirootfs-{VERSION}-{arch}.tar.gz"
    prefix = f"https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/{arch}/"
    urls = {name + ext: prefix + name + ext for ext in ("", ".sha256", ".asc")}
    urls["ncopa.asc"] = "https://alpinelinux.org/keys/ncopa.asc"
    dest.mkdir()
    for filename, url in urls.items():
        path = dest / filename
        if offline is not None:
            shutil.copyfile(offline / filename, path)
        else:
            run("curl", "-q", "--proto", "=https", "--retry", "2", "--max-time", "120",
                "-fsSL", "-o", path, download_url(url) if url.startswith(prefix) else url)
        path.chmod(0o444)

    archive = dest / name
    require(archive.stat().st_size == size and sha(archive) == digest, "archive size or SHA-256")
    require((dest / (name + ".sha256")).read_text().split() == [digest, name], "checksum file")
    with tempfile.TemporaryDirectory(dir=dest.parent) as tmp:
        keyring = Path(tmp) / "release.gpg"
        run("gpg", "--no-options", "--homedir", tmp, "--batch", "--dearmor",
            "-o", keyring, dest / "ncopa.asc")
        status = run("gpgv", "--homedir", tmp, "--keyring", keyring, "--status-fd", "1",
                     dest / (name + ".asc"), archive).decode()
        require(re.findall(r"^\[GNUPG:\] VALIDSIG (\S+)", status, re.M) == [KEY], "release signer")
    return archive, {"arch": arch, "machine": machine, "version": VERSION,
                     "signature": status, "urls": urls,
                     "sha256": {f: sha(dest / f) for f in urls}}


def inspect_files(disk, archive, manifest):
    interp = f"/lib/ld-musl-{manifest['arch']}.so.1"
    with tarfile.open(archive) as tar:
        for path in ["/bin/busybox", interp, "/sbin/apk", "/lib/apk/db/installed",
                     "/etc/ssl/certs/ca-certificates.crt", "/etc/apk/repositories"]:
            data = run("debugfs", "-R", "cat " + path, disk)
            require(data and data == tar.extractfile("." + path).read(), path)
            if path == "/bin/busybox":
                require(data[:6] == b"\x7fELF\x02\x01" and
                        struct.unpack_from("<H", data, 18)[0] == manifest["machine"], "ELF target")
                offset, = struct.unpack_from("<Q", data, 32)
                stride, count = struct.unpack_from("<HH", data, 54)
                headers = [struct.unpack_from("<IIQQQQ", data, offset + i * stride)
                           for i in range(count)]
                require([data[h[2]:h[2]+h[5]] for h in headers if h[0] == 3] ==
                        [interp.encode() + b"\0"], "BusyBox PT_INTERP")
                manifest["interpreter"] = interp
            if path.endswith("/installed"):
                packages = re.findall("^P:(.+)$", data.decode(), re.M)
                require(len(packages) == 16 and "openrc" not in packages, "Mini package database")
                manifest["packages"] = packages
    for path in ("/bin/sh", "/sbin/init", "/bin/busybox"):
        stat = run("debugfs", "-R", "stat " + path, disk).decode()
        require(re.search(r"User:\s+0\s+Group:\s+0\s", stat), path + " owner")
        if path.endswith("busybox"):
            require("Mode:  0755" in stat, path + " mode")
        else:
            require('Fast link dest: "/bin/busybox"' in stat, path + " link")


def build(stage, arch, offline):
    archive, manifest = sources(arch, stage / "source", offline)
    disk = stage / "base.ext4"
    run("mke2fs", "-q", "-t", "ext4", "-b", "4096", "-L", "alp-" + arch,
        "-O", "^orphan_file,^metadata_csum_seed", "-d", archive, disk, "256M")
    check = run("e2fsck", "-fn", disk)
    (stage / "fsck.log").write_bytes(check)
    header = run("dumpe2fs", "-h", disk).decode()
    (stage / "superblock.txt").write_text(header)
    fields = {key: val.strip() for line in header.splitlines() if ":" in line
              for key, val in [line.split(":", 1)]}
    require(fields["Block size"] == "4096" and "has_journal" in fields["Filesystem features"]
            and fields["Filesystem state"] == "clean", "ext4 geometry or journal")
    inspect_files(disk, archive, manifest)
    disk.chmod(0o444)
    manifest.update(volume=fields["Filesystem UUID"], base_sha256=sha(disk),
                    scope="host-preparation", guest="untested")
    (stage / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    clone(stage, stage / "run.ext4")


def clone(root, dest):
    base = root / "base.ext4"
    digest = json.loads((root / "manifest.json").read_text())["base_sha256"]
    require(sha(base) == digest, "modified baseline")
    with tempfile.TemporaryDirectory(dir=dest.parent) as tmp:
        copy = Path(tmp) / "copy"
        run("cp", "--sparse=always", "--reflink=auto", "--", base, copy)
        copy.chmod(0o600)
        require(sha(copy) == digest and not copy.samefile(base), "invalid writable copy")
        os.link(copy, dest)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=TARGETS)
    parser.add_argument("--output", type=Path, help="new fixture directory")
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--offline", type=Path, metavar="SOURCE")
    group.add_argument("--clone", type=Path, metavar="NEW_DISK")
    args = parser.parse_args()
    dest = (args.output or DEFAULT / args.arch).absolute()
    try:
        if args.clone:
            require(json.loads((dest / "manifest.json").read_text())["arch"] == args.arch,
                    "baseline architecture mismatch")
            clone(dest, args.clone)
            print(args.clone)
            return
        require(not dest.exists(), f"refusing to replace {dest}")
        dest.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=dest.parent) as tmp:
            stage = Path(tmp) / "fixture"
            stage.mkdir()
            build(stage, args.arch, args.offline)
            stage.rename(dest)
        print(f"host preparation only, guest untested: {dest}")
    except (OSError, ValueError, subprocess.CalledProcessError, tarfile.TarError, KeyError) as error:
        sys.exit(f"Alpine {args.arch} preparation failed: {error}")


if __name__ == "__main__":
    main()
