#!/usr/bin/env python3
"""Build Debian SysV roots from signed release indexes, without host mounts."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timezone
from email.utils import parsedate_to_datetime
import hashlib
import json
import lzma
import os
from pathlib import Path
import re
import shutil
import subprocess as sp
import tempfile
import tarfile

ROOT = Path(__file__).resolve().parents[2]
DEST = ROOT / "target/debian"
KEYRING = Path("/usr/share/keyrings/debian-archive-keyring.gpg")
TARGETS = {"x86_64": ("amd64", 62), "aarch64": ("arm64", 183), "riscv64": ("riscv64", 243),
           "loongarch64": ("loong64", 258)}
SUITE = "trixie"


def suite_for(deb):
    return "forky" if deb == "loong64" else SUITE


def cache_for(dest, deb):
    return dest / "cache/forky" if deb == "loong64" else dest / "cache"


TOOLS = """sysvinit-core sysv-rc initscripts login passwd bash dash coreutils util-linux apt dpkg
iproute2 iputils-ping netbase ifupdown ca-certificates procps net-tools curl wget file
diffutils grep sed findutils tar gzip xz-utils bzip2 jq sqlite3 python3-minimal""".split()


def require(ok, detail):
    if not ok:
        raise ValueError(detail)


def sha(path):
    with path.open("rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def fetch(args, relative, path, expected=None, size=None):
    require(re.fullmatch(r"[a-zA-Z0-9.+_~/-]+", relative) and
            not relative.startswith("/") and ".." not in relative.split("/"), "unsafe source path")
    path.parent.mkdir(parents=True, exist_ok=True)

    def check(candidate):
        require(size is None or candidate.stat().st_size == size, "size: " + relative)
        require(expected is None or sha(candidate) == expected, "digest: " + relative)

    if path.exists():
        check(path)
        return
    require(not args.offline, "offline input missing: " + relative)
    with tempfile.NamedTemporaryFile(dir=path.parent) as temp:
        sp.run(["curl", "-qfsSL", "--proto", "=https", "--retry", "3", "--connect-timeout", "12",
                "--max-time", "120", "--max-filesize", str(size or (4 << 20)), "-o", temp.name,
                args.mirror.rstrip("/") + "/" + relative], check=True)
        check(Path(temp.name))
        os.link(temp.name, path)


def index(args, deb):
    cache = cache_for(args.dest, deb)
    suite = suite_for(deb)
    release = cache / "InRelease"
    fetch(args, f"dists/{suite}/InRelease", release)
    result = sp.run(["gpgv", "--keyring", KEYRING, "--status-fd", "2", "--output", "-", release], check=True,
                    stdout=sp.PIPE, stderr=sp.PIPE, text=True)
    signatures = re.findall(r"^\[GNUPG:\] VALIDSIG ([0-9A-F]+) ", result.stderr, re.M)
    text = "\n" + result.stdout
    require(signatures and "\nOrigin: Debian\n" in text and f"\nCodename: {suite}\n" in text,
            "unexpected Debian release")
    architectures = re.search(r"^Architectures: (.+)$", text, re.M)
    require(architectures and deb in architectures[1].split(), "ISA absent from release")
    if suite == "forky":
        require("\nSuite: testing\n" in text, "expected Debian testing")
        if not args.offline:
            expiry = re.search(r"^Valid-Until: (.+)$", text, re.M)
            require(expiry and parsedate_to_datetime(expiry[1]) > datetime.now(timezone.utc), "expired testing index")
        version = "forky/sid"  # base-files /etc/debian_version, checked in the guest
    else:
        version = re.search(r"^Version: (13\.\d+)$", text, re.M)[1]
    relative = f"main/binary-{deb}/Packages.xz"
    digest, size = re.findall(r"^ ([a-f0-9]{64})\s+(\d+) " + re.escape(relative) + "$", text, re.M)[0]
    path = cache / (deb + ".xz")
    if suite == "forky":
        relative = f"main/binary-{deb}/by-hash/SHA256/{digest}"
    fetch(args, f"dists/{suite}/" + relative, path, digest, int(size))
    info = dict(distribution="Debian", version=version, release_sha256=sha(release),
                signers=signatures, index_sha256=digest)
    if suite == "forky":
        info["suite"] = suite
    return path, info


def closure(path, deb, extra=()):
    packages, providers, duplicates = {}, {}, set()
    fields = {"Package", "Architecture", "Version", "Priority", "Essential", "Filename",
              "SHA256", "Size", "Pre-Depends", "Depends", "Provides"}
    with lzma.open(path, "rt", encoding="utf-8") as f:
        row = {}
        for line in f:
            if line != "\n":
                key, _, val = line.partition(": ")
                if key in fields:
                    row[key] = val.rstrip()
                continue
            if not row:
                continue
            name = row["Package"]
            require(row["Architecture"] in (deb, "all"), "package: " + name)
            if name in packages:
                duplicates.add(name)
            packages[name] = row
            for alias in row.get("Provides", "").split(","):
                if alias.strip():
                    providers.setdefault(alias.split()[0], []).append(name)
            row = {}
    selected = set(TOOLS + list(extra))
    selected.update(k for k, r in packages.items() if r.get("Priority") == "required"
                    or r.get("Essential") == "yes")
    todo = sorted(selected)
    while todo:
        name = todo.pop()
        for field in ("Pre-Depends", "Depends"):
            for expr in packages[name].get(field, "").split(","):
                if not expr.strip():
                    continue
                choices = [x.strip().split()[0].split(":")[0] for x in expr.split("|")]
                choices += [p for x in choices for p in providers.get(x, [])]
                if any(x in selected for x in choices):
                    continue
                dep = next((x for x in choices if x in packages), None)
                require(dep, f"missing {name} dependency {expr}")
                selected.add(dep)
                todo.append(dep)
    require(not selected & duplicates, f"ambiguous versions: {selected & duplicates}")
    return {name: packages[name] for name in sorted(selected)}


def download(args, packages, deb):
    def get(row):
        path = cache_for(args.dest, deb) / row["Filename"]
        require(row["Filename"].startswith("pool/main/") and path.suffix == ".deb", "unexpected pool path")
        fetch(args, row["Filename"], path, row["SHA256"], int(row["Size"]))
        return path
    with ThreadPoolExecutor(max_workers=6) as workers:
        return dict(zip(packages, workers.map(get, packages.values()), strict=True))


def inventory(packed, evidence, packages):
    with tarfile.open(packed) as archive, (evidence / "files.jsonl").open("w") as log:
        for item in archive:
            if item.isdir():
                continue
            path = "/" + item.name.removeprefix("./")
            info = dict(path=path, uid=item.uid, gid=item.gid, mode=f"{item.mode:04o}",
                        package=packages.get(path))
            if item.isfile():
                info["sha256"] = hashlib.file_digest(archive.extractfile(item), "sha256").hexdigest()
            elif item.issym() or item.islnk():
                info["link"] = item.linkname
            else:
                raise ValueError("unexpected member: " + path)
            print(json.dumps(info, ensure_ascii=False), file=log)


def prepare(args):
    deb, machine = TARGETS[args.arch]
    path, info = index(args, deb)
    size_mib = (args.size_mib or 4096) if args.guest else 256
    services = args.configure or args.guest
    packages = closure(path, deb, ("cron", "dropbear-bin", "hello") if services else ())
    print(args.arch, info["version"], len(packages), "packages", flush=True)
    paths = download(args, packages, deb)
    if args.download_only:
        return
    target = (args.output or args.dest) / args.arch
    require(not target.exists(), "refusing to replace " + str(target))
    target.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=target.parent) as tmp:
        stage = Path(tmp).resolve()
        output = stage / "product"
        evidence = output / "system"
        evidence.mkdir(parents=True)
        debs = stage / "debs"
        debs.mkdir()
        origin = {}
        if services:
            row = packages.pop("hello")
            fixture = stage / "hello.deb"
            shutil.copyfile(paths.pop("hello"), fixture)
            require(sha(fixture) == row["SHA256"], "changed fixture")
            info["fixture"] = dict(name="hello", version=row["Version"], sha256=row["SHA256"],
                                   path="/var/cache/glenda/hello.deb", filename=row["Filename"])
            origin[info["fixture"]["path"]] = "hello"
        for name, package in paths.items():
            file = debs / package.name
            shutil.copyfile(package, file)
            require(sha(file) == packages[name]["SHA256"], "changed input: " + name)
            with sp.Popen(["ar", "p", file, next(x for x in sp.check_output(
                    ["ar", "t", file], text=True).splitlines() if x.startswith("data.tar."))],
                    stdout=sp.PIPE) as stream:
                members = sp.check_output(["bsdtar", "-tf", "-"], stdin=stream.stdout, text=True)
                require(stream.wait() == 0, "unreadable " + name)
            for member in members.splitlines():
                if not member.endswith("/"):
                    origin["/" + member.removeprefix("./")] = name
        mode = "configured" if args.configure else ("guest" if args.guest else "unpacked")
        cmd = ["fakeroot", "bash", Path(__file__).with_name("stage.sh").resolve(), stage, mode]
        if args.configure:
            require(os.uname().machine == args.arch, "configuration requires a native host")
            cmd = ["unshare", "-Ur", *cmd, args.fakeroot_lib.resolve(strict=True)]
        with (evidence / "stage.log").open("wb") as log:
            result = sp.run(cmd, stdout=log, stderr=sp.STDOUT, env=dict(
                PATH=os.environ["PATH"], LC_ALL="C", GLENDA_SUITE=suite_for(deb), FAKEROOTDONTTRYCHOWN="1"))
        if result.returncode:
            shutil.copyfile(evidence / "stage.log", target.parent / (args.arch + ".failed.log"))
            raise ValueError("Debian staging failed, see " + str(target.parent / (args.arch + ".failed.log")))
        packed = stage / "root.tar"
        inventory(packed, evidence, origin)
        disk = output / "system.ext4"
        geometry = ["-J", "size=16", "-G", "2", "-i", "16384"] if args.guest else ["-N", "65536"]
        sp.run(["mke2fs", "-q", "-t", "ext4", "-b", "4096", *geometry,
                "-L", "deb-" + args.arch, "-O", "^orphan_file,^metadata_csum_seed",
                "-d", packed, disk, f"{size_mib}M"], check=True)
        require(disk.stat().st_size == size_mib << 20, "unexpected volume size")
        disk.chmod(0o400)
        with (evidence / "fsck.log").open("wb") as log:
            sp.run(["e2fsck", "-fn", disk], stdout=log, stderr=sp.STDOUT, check=True)
        for executable in ("usr/sbin/init", "usr/bin/login", "usr/bin/dash", "usr/bin/bash",
                           "usr/bin/dpkg", "usr/bin/apt", "usr/bin/ls"):
            data = sp.check_output(["debugfs", "-R", "cat /" + executable, disk], stderr=sp.PIPE)
            require(data.startswith(b"\x7fELF\x02\x01") and int.from_bytes(data[18:20], "little") == machine
                    and data == (stage / "root" / executable).read_bytes(), "wrong target: " + executable)
        if args.configure:
            status = (stage / "root/var/lib/dpkg/status").read_text()
            installed = {}
            for entry in status.split("\n\n"):
                if "\nStatus: install ok installed\n" in entry:
                    installed[entry.splitlines()[0].split(": ")[1]] = re.search(r"^Version: (.+)$", entry, re.M)[1]
            require(installed == {k: v["Version"] for k, v in packages.items()}, "unconfigured packages")
        shutil.copyfile(path.parent / "InRelease", evidence / "InRelease")
        (evidence / "packages.json").write_text(json.dumps(packages, indent=2) + "\n")
        info.update(arch=args.arch, debian_arch=deb, machine=machine, stage=mode, size_mib=size_mib,
                    initial_sha256=sha(disk),
                    files_sha256=sha(evidence / "files.jsonl"), packages_sha256=sha(evidence / "packages.json"),
                    packages={name: row["Version"] for name, row in packages.items()})
        (evidence / "manifest.json").write_text(json.dumps(info, indent=2) + "\n")
        output.rename(target)
        print(target, info["initial_sha256"], flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=TARGETS)
    parser.add_argument("--dest", type=Path, default=DEST)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--mirror", default="https://deb.debian.org/debian")
    parser.add_argument("--download-only", action="store_true")
    modes = parser.add_mutually_exclusive_group()
    modes.add_argument("--configure", action="store_true")
    modes.add_argument("--guest", action="store_true")
    parser.add_argument("--fakeroot-lib", type=Path, default=Path("/usr/lib/libfakeroot/libfakeroot.so"))
    parser.add_argument("--size-mib", type=int, choices=(512, 1024, 2048, 4096),
                        help="guest staging volume capacity in MiB (default 4096)")
    args = parser.parse_args()
    if args.size_mib and not args.guest:
        parser.error("--size-mib requires --guest")
    args.dest = args.dest.resolve()
    os.umask(0o077)
    prepare(args)
