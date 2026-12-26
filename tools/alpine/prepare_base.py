#!/usr/bin/env python3
"""Prepare one Alpine 3.25 serial-login disk without running any guest code."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import subprocess
import sys
import tarfile
import tempfile

from mirrors import download_url
from rootfs import DEFAULT, TARGETS, require, run, sha, sources

HOST = "apk-tools-3.0.13-1-x86_64.pkg.tar.zst"
HOST_SHA = "4f2abf2893792d90a0a30e7ad58bc91fdd8fd8b7b165417841a23177f45d555b"
HOST_SIG_SHA = "343354a722cfc9c8c270b6310b490859ad667dbf5967cbfc331a6074741b873b"
HOST_URL = "https://archive.archlinux.org/packages/a/apk-tools/"
REPO = "https://dl-cdn.alpinelinux.org/alpine/v3.25/main/"
LOCK = Path(__file__).with_name("base-packages.json")
LEVELS = {
    "sysinit": ["osclock", "devfs", "procfs", "sysfs"],
    "boot": ["fsck", "root", "localmount", "hostname", "bootmisc", "syslog"],
    "default": ["crond"],
    "shutdown": ["killprocs", "mount-ro"],
}
MODULES_REASON = (
    "Glenda provides built-in IPv4 networking and has no loadable Linux kernel "
    "modules. Leave the Alpine module list empty instead of requesting af_packet "
    "and ipv6. OpenRC and its modules service remain unchanged."
)
SERIAL = "ttyS0::respawn:/sbin/getty -L 115200 ttyS0 vt100"
FSTAB = "/dev/vda\t/\text4\trw\t0 0\n"


def artifact(cache, dest, name, prefix, digest, offline):
    """Use only locked bytes, including when the repository has moved on."""
    cached = cache / name
    path = dest / name
    if cached.exists():
        shutil.copyfile(cached, path)
    else:
        require(not offline, f"offline input missing: {cached}")
        url = prefix + name
        run("curl", "-q", "--proto", "=https", "-fsSL", "--retry", "2",
            "--max-time", "120", "-o", path, download_url(url) if prefix.startswith(REPO) else url)
    require(sha(path) == digest, f"unexpected SHA-256 for {name}")
    path.chmod(0o444)
    if not cached.exists():
        cache.mkdir(parents=True, exist_ok=True)
        try:
            os.link(path, cached)
        except FileExistsError:
            require(sha(cached) == digest, f"cache conflict: {cached}")
    return path


def native_apk(cache, stage, evidence, offline):
    """Extract a pinned host apk-tools package after distro authentication."""
    pkg = artifact(cache, stage, HOST, HOST_URL, HOST_SHA, offline)
    sig = artifact(cache, stage, HOST + ".sig", HOST_URL, HOST_SIG_SHA, offline)
    log = run("pacman-key", "--verify", sig, pkg, stderr=subprocess.STDOUT)
    (evidence / "host-signature.log").write_bytes(log)
    host = stage / "host"
    host.mkdir()
    run("bsdtar", "-xf", pkg, "-C", host, "usr/bin/apk", "usr/lib/libapk.so.3.0.0")
    return ["env", f"LD_LIBRARY_PATH={host}/usr/lib", host / "usr/bin/apk"]


def configure(archive, config, evidence):
    config.mkdir()
    with tarfile.open(archive) as tar:
        files = {n: tar.extractfile("./etc/" + n).read().decode()
                 for n in ("inittab", "fstab", "passwd", "shadow", "group")}
        require("ttyS0" in tar.extractfile("./etc/securetty").read().decode().splitlines(),
                "serial root login is not authorized")
    files["inittab"], count = re.subn(r"^tty[1-6]::respawn:.*\n", "", files["inittab"], flags=re.M)
    require(count == 6 and "#" + SERIAL in files["inittab"], "unexpected Alpine console layout")
    files["inittab"] = files["inittab"].replace("#" + SERIAL, SERIAL)
    files["fstab"] = FSTAB
    files["passwd"] += "glenda:x:1000:1000:Serial test:/home/glenda:/bin/sh\n"
    files["group"] += "glenda:x:1000:\n"
    credentials = {user: secrets.token_hex(12) for user in ("glenda", "root")}
    hashes = {user: run("openssl", "passwd", "-6", "-stdin",
                        input=(password + "\n").encode()).decode().strip()
              for user, password in credentials.items()}
    require(files["shadow"].startswith("root:*:"), "unexpected Mini root account")
    files["shadow"] = files["shadow"].replace("root:*:", "root:" + hashes["root"] + ":", 1)
    files["shadow"] += "glenda:" + hashes["glenda"] + "::0:::::\n"
    secret = evidence / "credentials.json"
    secret.write_text(json.dumps(credentials, indent=2) + "\n")
    secret.chmod(0o600)
    for name, text in files.items():
        (config / name).write_text(text)
    links = [f"{level}/{service}" for level, services in LEVELS.items() for service in services]
    (config / "links").write_text("\n".join(links) + "\n")
    return {name: sha(config / name) for name in files}


# Preserve original uid/gid, modes and hardlinks in a single fakeroot session.
# The only program consuming target packages is the host's verified apk.
ASSEMBLE = """
set -eu
archive=$1 root=$2 config=$3 output=$4
shift 4
umask 022
tar --numeric-owner --same-owner --same-permissions --xattrs -xzf "$archive" -C "$root"
"$@" add --no-scripts --no-commit-hooks alpine-base
cd "$root"
for file in passwd shadow group inittab fstab; do
    test -f "etc/$file" && ! test -L "etc/$file" || exit 1
    cat "$config/$file" > "etc/$file"
done
test -f etc/modules && ! test -L etc/modules || exit 1
cat etc/modules > "$config/modules.original"
: > etc/modules
mkdir -m 0700 home/glenda
chown 1000:1000 home/glenda
while read -r link; do
    test -x "etc/init.d/${link#*/}"
    ln -s "/etc/init.d/${link#*/}" "etc/runlevels/$link"
done < "$config/links"
tar --numeric-owner --xattrs -cf "$output" .
"""


def packages(root):
    data = (root / "lib/apk/db/installed").read_text()
    return dict(re.findall(r"^P:(.+)\nV:(.+)$", data, flags=re.M))


def verify_packages(host, stage, evidence, archive, arch, repo, paths):
    # Trust only the keys from the GPG-verified Mini, never an index-provided key.
    check = stage / "trust"
    check.mkdir()
    run("tar", "-xzf", archive, "-C", check, "./etc/apk/keys")
    policy = ["--arch", arch, "--no-network", "--no-cache",
              "--repositories-file", "/dev/null", "-X", repo.parent]
    verified = run(*host, "--root", check, *policy, "verify", *paths, stderr=subprocess.STDOUT)
    (evidence / "signatures.log").write_bytes(verified)
    require(verified.count(b": OK") == len(paths), "incomplete package verification")
    return policy


def assemble(stage, evidence, archive, arch, cache, offline):
    host = native_apk(cache, stage, evidence, offline)
    repo = evidence / "main" / arch
    repo.mkdir(parents=True)
    lock = json.loads(LOCK.read_text())[arch]
    paths = [artifact(cache / arch, repo, name, REPO + arch + "/", digest, offline)
             for name, digest in lock.items()]
    policy = verify_packages(host, stage, evidence, archive, arch, repo, paths)
    config = stage / "config"
    changes = configure(archive, config, evidence)
    root = stage / "root"
    root.mkdir()
    image = stage / "system.tar"
    log = run(*host[:-1], "fakeroot", "sh", "-c", ASSEMBLE, "assemble", archive, root, config,
              image, host[-1], "--root", root, *policy)
    (evidence / "install.log").write_bytes(log)
    original = evidence / "modules.original"
    shutil.copyfile(config / "modules.original", original)
    require(original.read_text().splitlines() == ["af_packet", "ipv6"],
            "unexpected Alpine module configuration")
    require((root / "etc/modules").read_bytes() == b"", "nonempty module list")
    changes["modules"] = sha(root / "etc/modules")
    modules = dict(original=original.name, original_sha256=sha(original),
                   configured="empty", reason=MODULES_REASON)
    (evidence / "modules.log").write_text(MODULES_REASON + "\n")
    db = packages(root)
    require(len(db) == 27 and {"alpine-base", "openrc", "busybox-openrc"} <= db.keys(),
            "incomplete Alpine package database")
    return image, root, dict(packages=db, main=REPO + arch + "/", sha256_packages=lock,
                             native_apk=HOST_URL + HOST, native_sha256=HOST_SHA,
                             runlevels=LEVELS, config_sha256=changes, modules=modules)


def official_paths(arch):
    interp = f"/lib/ld-musl-{arch}.so.1"
    files = {interp, "/sbin/apk", "/bin/busybox", "/sbin/openrc", "/sbin/openrc-run",
             "/sbin/rc-service", "/bin/rc-status"}
    links = {p: "/bin/busybox" for p in
             ("/bin/sh", "/sbin/init", "/sbin/getty", "/bin/login", "/usr/sbin/crond")}
    links[f"/lib/libc.musl-{arch}.so.1"] = Path(interp).name
    configured = {}
    for level, services in LEVELS.items():
        for service in services:
            target = "/etc/init.d/" + service
            files.add(target)
            configured[f"/etc/runlevels/{level}/{service}"] = target
    return files, links, configured


def official_sources(arch, archive, repo):
    """Read only the pinned transaction, even in a shared package cache."""
    files, links, configured = official_paths(arch)
    locked = json.loads(LOCK.read_text())[arch]
    packages = [repo/name for name in sorted(locked) if name.endswith(".apk")]
    require(all(sha(pkg) == locked[pkg.name] for pkg in packages), "changed base package")

    # The locked transaction upgrades BusyBox and busybox-binsh from Mini.
    # APK v2 stores the signature, control and data in concatenated tar streams.
    records = {}
    for source in [archive, *packages]:
        with tarfile.open(source, ignore_zeros=True) as tar:
            for member in tar:
                path = "/" + member.name.removeprefix("./")
                if path not in files and path not in links:
                    continue
                require(member.uid == member.gid == 0, "source ownership: " + path)
                record = dict(source=source.name, mode=f"{member.mode:04o}")
                if path in links:
                    require(member.issym() and member.linkname == links[path], "source link: " + path)
                    record.update(target=member.linkname)
                else:
                    require(member.isfile() and member.size and member.mode & 0o111,
                            "source executable: " + path)
                    record.update(sha256=hashlib.sha256(tar.extractfile(member).read()).hexdigest())
                records[path] = record
    require(records.keys() == files | links.keys(), "missing official file")
    for path, target in configured.items():
        records[path] = dict(source="runlevel configuration", mode="0777", target=target)
    for path, target in (links | configured).items():
        records[path]["target_sha256"] = records[str(Path(path).parent / target)]["sha256"]
    return dict(sorted(records.items()))


def official_files(disk, arch, archive, repo):
    """Compare ext4 directly with signed inputs, never with cached file hashes."""
    records = official_sources(arch, archive, repo)

    def debug(command):
        return run("debugfs", "-R", command, disk, stderr=subprocess.PIPE)

    for level, services in LEVELS.items():
        listing = debug("ls -p /etc/runlevels/" + level).decode().splitlines()
        names = {line.split("/")[5] for line in listing if line}
        require(names == {".", "..", *services}, "runlevel membership: " + level)
    for path, entry in records.items():
        stat = debug("stat " + path).decode()
        require(re.search(r"User:\s+0\s+Group:\s+0\s", stat)
                and re.search(r"Mode:\s+" + entry["mode"] + r"\s", stat), "disk metadata: " + path)
        if "target" in entry:
            target = entry["target"]
            require("Type: symlink" in stat and f'Fast link dest: "{target}"' in stat.splitlines(),
                    "disk link: " + path)
        else:
            require("Type: regular" in stat and
                    hashlib.sha256(debug("cat " + path)).hexdigest() == entry["sha256"],
                    "disk content: " + path)
    return records


def require_baseline(disk):
    require(not disk.is_symlink() and disk.is_file() and disk.stat().st_mode & 0o777 == 0o400,
            "system disk must be a private read-only file")


def audit(arch, dest, cache, output):
    """Reauthenticate an existing baseline without modifying its disk or evidence."""
    meta = json.loads((dest / "system/manifest.json").read_text())
    disk = dest / "system.ext4"
    require_baseline(disk)
    require(meta["arch"] == arch and meta["initial_sha256"] == sha(disk)
            and meta["runlevels"] == LEVELS and meta["native_sha256"] == HOST_SHA,
            "unexpected cached system")
    with tempfile.TemporaryDirectory(dir=output) as tmp:
        stage = Path(tmp)
        archive, mini = sources(arch, stage / "source", dest / "source")
        require(meta["sha256"] == mini["sha256"] and meta["version"] == mini["version"],
                "unexpected cached Mini")
        host = native_apk(cache, stage, stage, True)
        repo = stage / "main" / arch
        repo.mkdir(parents=True)
        lock = json.loads(LOCK.read_text())[arch]
        require(meta["sha256_packages"] == lock, "unexpected cached package list")
        paths = [artifact(dest / "system/main" / arch, repo, name, "", digest, True)
                 for name, digest in lock.items()]
        verify_packages(host, stage, stage, archive, arch, repo, paths)
        records = official_files(disk, arch, archive, repo)
        require(meta.get("official_files", records) == records, "changed official file evidence")
        meta.update(official_files=records, signature=mini["signature"],
                    apk_signatures=(stage / "signatures.log").read_text(),
                    host_signature=(stage / "host-signature.log").read_text())
    return meta


def inspect(disk, root, arch, evidence):
    (evidence / "fsck.log").write_bytes(run("e2fsck", "-fn", disk))
    header = run("dumpe2fs", "-h", disk).decode()
    (evidence / "superblock.txt").write_text(header)
    fields = {k: v.strip() for line in header.splitlines() if ":" in line
              for k, v in [line.split(":", 1)]}
    require(disk.stat().st_size == 256 << 20 and fields["Block size"] == "4096"
            and "has_journal" in fields["Filesystem features"]
            and fields["Filesystem state"] == "clean", "ext4 geometry or journal")

    def debug(command):
        return run("debugfs", "-R", command, disk, stderr=subprocess.PIPE)

    for path in ("bin/busybox", "sbin/openrc", "sbin/rc-service", "sbin/apk",
                 f"lib/ld-musl-{arch}.so.1", "lib/apk/db/installed", "lib/apk/db/scripts.tar.gz",
                 "etc/init.d/crond", "etc/inittab", "etc/fstab", "etc/shadow"):
        expected = (root / path).read_bytes()
        require(expected and debug("cat /" + path) == expected, "disk content: " + path)
    require(b"Type: regular" in debug("stat /etc/modules")
            and debug("cat /etc/modules") == b"", "disk content: etc/modules")
    for path in ("bin/sh", "sbin/init", "sbin/getty", "bin/login", "usr/sbin/crond"):
        require(b'Fast link dest: "/bin/busybox"' in debug("stat /" + path), "applet: " + path)
    for path, uid, gid, mode in (("home/glenda", 1000, 1000, "0700"),
                                  ("etc/shadow", 0, 42, "0640"), ("bin/bbsuid", 0, 0, "04111")):
        stat = debug("stat /" + path).decode()
        require(re.search(rf"User:\s+{uid}\s+Group:\s+{gid}\s", stat)
                and re.search(rf"Mode:\s+{mode}\s", stat), "owner/mode: " + path)
    return fields["Filesystem UUID"]


def prepare(arch, dest, cache, offline):
    disk = dest / "system.ext4"
    require(not disk.exists() and not (dest / "system").exists(), "system disk or records exist")
    with tempfile.TemporaryDirectory(dir=dest) as tmp:
        stage = Path(tmp)
        evidence = stage / "system"
        evidence.mkdir(mode=0o700)
        archive, manifest = sources(arch, stage / "source", dest / "source")
        image, root, details = assemble(stage, evidence, archive, arch, cache, offline)
        work = stage / disk.name
        run("mke2fs", "-q", "-t", "ext4", "-b", "4096", "-L", "alp-" + arch,
            "-O", "^orphan_file,^metadata_csum_seed", "-d", image, work, "256M")
        # The published baseline carries login credentials. Only disposable
        # copies may be writable, including during the first offline run.
        work.chmod(0o400)
        volume = inspect(work, root, arch, evidence)
        details["official_files"] = official_files(work, arch, archive, evidence / "main" / arch)
        manifest.update(**details, volume=volume, initial_sha256=sha(work), guest="untested")
        (evidence / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
        evidence.rename(dest / "system")
        os.link(work, disk)
    return disk


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=TARGETS)
    parser.add_argument("--fixture", type=Path, help="existing Mini fixture directory")
    parser.add_argument("--cache", type=Path, default=DEFAULT / "packages")
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--audit", type=Path, metavar="REPORT",
                        help="offline verification only, write a fresh JSON report")
    args = parser.parse_args()
    try:
        dest = (args.fixture or DEFAULT / args.arch).absolute()
        if args.audit:
            report = audit(args.arch, dest, args.cache.absolute(), args.audit.absolute().parent)
            with args.audit.open("x") as stream:
                json.dump(report, stream, indent=2)
                stream.write("\n")
        else:
            print(prepare(args.arch, dest, args.cache.absolute(), args.offline))
    except (OSError, ValueError, subprocess.CalledProcessError, tarfile.TarError, KeyError) as e:
        sys.exit(f"Alpine system preparation failed: {e}")
