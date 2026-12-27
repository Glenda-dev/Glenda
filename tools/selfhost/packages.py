#!/usr/bin/env python3
"""Prepare a signed two-repository Alpine v3.25 build mirror without running guest code.

Use --offline to revalidate a retained mirror, or --plan to resolve only.
Inputs are the authenticated Mini archives and native apk from tools/alpine.
Only the selected package closure is mirrored. Never regenerate APKINDEX.
"""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile

sys.dont_write_bytecode = True
sys.path.insert(0, str(Path(__file__).resolve().parents[1]/"alpine"))
from mirrors import download_url
from prepare_base import HOST_SHA, native_apk, packages
from rootfs import DEFAULT, TARGETS, require, run, sha, sources

# An Alpine SSH target does not imply a self-hosting toolchain.
BUILD_ARCHES = ("x86_64", "aarch64", "riscv64")

BASE = "https://dl-cdn.alpinelinux.org/alpine/v3.25/"
REPOS = ("main", "community")
INDEX = "APKINDEX.tar.gz"
TOOLS = ("rust cargo rust-src llvm llvm-dev clang23 lld23 build-base go cmake ninja-is-really-ninja mtools "
         "sfdisk flock util-linux-dev bash tar coreutils python3 git bc bison flex perl openssl-dev "
         "elfutils-dev libelf pahole zlib-dev xz gzip diffutils findutils make pkgconf "
         "linux-headers cpio zstd openssl dropbear dropbear-openrc").split()
LINUX_TOOLS = ("llvm clang23 lld23 build-base bash tar coreutils python3 git bc bison flex perl "
               "openssl-dev elfutils-dev libelf pahole zlib-dev xz gzip diffutils findutils make "
               "pkgconf linux-headers cpio zstd openssl dropbear dropbear-openrc").split()


def tool_names(arch, linux=False):
    if linux:
        return LINUX_TOOLS.copy()
    return TOOLS + (["rust-uefi"] if arch in ("aarch64", "x86_64") else [])


def acquire(root, path, offline, size=None):
    if path.is_file():
        require(size is None or path.stat().st_size == size, f"wrong size: {path.name}")
        return
    require(not offline, f"offline input missing: {path.name}")
    url = download_url(BASE + path.relative_to(root).as_posix())
    with tempfile.NamedTemporaryFile(dir=path.parent) as temp:
        run("curl", "-q", "--proto", "=https", "-fsSL", "--retry", "3",
            "--connect-timeout", "15", "--max-time", "240", "--max-filesize",
            str(size or 32 << 20), "-o", temp.name, url)
        require(size is None or os.fstat(temp.fileno()).st_size == size, f"short download: {path.name}")
        os.fchmod(temp.fileno(), 0o444)
        os.link(temp.name, path)


def verify(apk, paths):
    log = run(*apk, "verify", *paths, stderr=subprocess.STDOUT)
    require(log.count(b": OK") == len(paths), "incomplete signature verification")
    return log


def records(index):
    with tarfile.open(index, ignore_zeros=True) as archive:
        data = archive.extractfile("APKINDEX").read().decode()
    for block in data.strip().split("\n\n"):
        yield dict(line.split(":", 1) for line in block.splitlines())


def resolve(root, arch, apk, offline, *, linux=False, ssh_only=False):
    indexes = [root/repo/arch/INDEX for repo in (("main",) if ssh_only else REPOS)]
    for index in indexes:
        index.parent.mkdir(parents=True, exist_ok=True)
        acquire(root, index, offline)
    log = verify(apk, indexes)
    catalog = {}
    for index in indexes:
        for row in records(index):
            path = index.parent/(row["P"]+"-"+row["V"]+".apk")
            catalog[path] = row
        apk.extend(["-X", index.parent.parent])
    names = {row["P"] for row in catalog.values()}
    if ssh_only:
        from ssh_session import PACKAGES
        tools = list(PACKAGES)
    else:
        tools = tool_names(arch, linux)
    require(not set(tools)-names, f"missing {arch} packages: {sorted(set(tools)-names)}")
    # The verified Alpine base already supplies musl and zlib.
    recursion = [] if ssh_only else ["--recursive"]
    paths = run(*apk, "fetch", *recursion, "--url", "--simulate", *tools).decode().splitlines()
    selected = {}
    for line in paths:
        path = Path(line)
        require(path.parent in [i.parent for i in indexes] and path.name.endswith(".apk"),
                "unexpected repository path")
        row = catalog[path]
        require(row["A"] in (arch, "noarch") and row["P"] not in selected, "unexpected package")
        selected[row["P"]] = dict(version=row["V"], bytes=int(row["S"]), installed=int(row["I"]),
                                  path=path.relative_to(root).as_posix())
    require(set(tools) <= selected.keys(), "missing tools")
    info = dict(arch=arch, repository=BASE, native_apk_sha256=HOST_SHA, tools=tools,
                indexes={idx.relative_to(root).as_posix():sha(idx) for idx in indexes},
                packages=selected, download_bytes=sum(row["bytes"] for row in selected.values()),
                installed_bytes=sum(row["installed"] for row in selected.values()))
    shift, unit = (10, "KiB") if ssh_only else (20, "MiB")
    print(arch, len(selected), "packages,", info["download_bytes"] >> shift, unit, "compressed,",
          info["installed_bytes"] >> shift, unit, "installed", flush=True)
    print(" ".join(name+"="+selected[name]["version"] for name in tools), flush=True)
    return info, log


def inventory(directory, output):
    count = 0
    with output.open("w") as stream:
        for path in sorted(directory.rglob("*")):
            name = path.relative_to(directory).as_posix()
            if name.startswith(("etc/apk/keys/", "lib/apk/db/", "var/log/apk", "etc/apk/world")):
                continue
            entry = dict(path="/"+name)
            if path.is_symlink():
                entry["link"] = os.readlink(path)
            elif path.is_file():
                entry.update(bytes=path.stat().st_size, mode=oct(path.stat().st_mode & 0o7777), sha256=sha(path))
            else:
                continue
            print(json.dumps(entry, separators=(",", ":")), file=stream)
            count += 1
    return count


def tool_paths(root, arch):
    """Resolve tool links inside the staged filesystem and check ELF e_machine."""
    tools = {}
    names = ("rustc cargo llvm-config llvm-link llvm-readelf llvm-nm clang clang++ ld.lld lld-link "
             "gcc g++ make go cmake ninja mformat mmd mcopy sfdisk flock bash tar python3")
    for name in names.split():
        choices = [root/folder/name for folder in ("bin", "sbin", "usr/bin", "usr/sbin")]
        link = next((p for p in choices if p.is_symlink() or p.is_file()), None)
        require(link is not None, f"missing command {name}")
        path = link
        for _ in range(12):
            if not path.is_symlink():
                break
            target = os.readlink(path)
            path = Path(os.path.normpath(root/target[1:] if target.startswith("/") else path.parent/target))
            require(path.is_relative_to(root), f"external command link {name}")
        require(not path.is_symlink() and path.resolve().is_relative_to(root)
                and path.is_file() and path.stat().st_mode & 0o111, f"bad command {name}")
        with path.open("rb") as stream:
            header = stream.read(20)
        require(header[:6] == b"\x7fELF\x02\x01" and int.from_bytes(header[18:20], "little") == TARGETS[arch][0],
                f"wrong ELF architecture for {name}")
        tools[name] = "/" + link.relative_to(root).as_posix()
    return tools


def prepare(root, arch, host, args):
    dest = root/arch
    dest.mkdir(exist_ok=True)
    if args.ssh_only and (dest/"manifest.json").exists():
        prior = json.loads((dest/"manifest.json").read_text())
        require(prior.get("ssh_only") is True, "refusing to replace a full toolchain mirror")
    with tempfile.TemporaryDirectory(dir=dest) as tmp:
        stage = Path(tmp)
        archive, _ = sources(arch, stage/"source", DEFAULT/arch/"source")
        trust = stage/"root"
        trust.mkdir()
        run("tar", "-xzf", archive, "-C", trust, "./etc/apk/keys")
        apk = [*host, "--root", trust, "--arch", arch, "--no-network", "--no-cache",
               "--repositories-file", "/dev/null"]
        info, log = resolve(root, arch, apk, args.offline, ssh_only=args.ssh_only)
        info["mini_sha256"] = sha(archive)
        rows = info["packages"]
        if args.plan:
            return
        require(info["download_bytes"] < (1 << 30) and info["installed_bytes"] < (2 << 30),
                "unexpectedly large toolchain")

        def download(row):
            path = root/row["path"]
            cached = DEFAULT/"packages"/arch/path.name
            if not args.offline and not path.exists() and cached.is_file():
                shutil.copyfile(cached, path)
                path.chmod(0o444)
            acquire(root, path, args.offline, row["bytes"])
            row["sha256"] = sha(path)
            return path

        paths = [download(row) for row in sorted(rows.values(), key=lambda r:-r["bytes"])]
        log += verify(apk, paths)
        (stage/"signatures.log").write_bytes(log.replace(str(root).encode()+b"/", b""))
        if args.ssh_only:
            require(set(rows) == set(info["tools"]), "unexpected SSH package set")
            info["ssh_only"] = True
            (stage/"manifest.json").write_text(json.dumps(info, indent=2, sort_keys=True)+"\n")
            for name in ("signatures.log", "manifest.json"):
                (stage/name).replace(dest/name)
            return
        tools = [name+"="+rows[name]["version"] for name in info["tools"]]
        (stage/"packages.txt").write_text("\n".join(tools)+"\n")
        # Preserve fakeroot's LD_LIBRARY_PATH when supplying libapk. Never run
        # target scripts, triggers, or local commit hooks on the build host.
        install = run(*host[:-1], "fakeroot", *apk[len(host)-1:], "add", "--initdb",
                      "--no-commit-hooks", "--no-scripts", *tools)
        (stage/"install.log").write_bytes(install)
        require(packages(trust) == {k:r["version"] for k,r in rows.items()}, "installed set mismatch")
        # GenFw links with -luuid even when sfdisk has already pulled in
        # libuuid.so.1. Check the actual linker name in each staged root.
        uuid = trust/"usr/lib/libuuid.so"
        require(uuid.resolve().is_relative_to(trust) and uuid.is_file(),
                f"missing {arch} libuuid linker name for GenFw")
        info["tools_on_disk"] = tool_paths(trust, arch)
        info["files"] = inventory(trust, stage/"files.jsonl")
        info["files_sha256"] = sha(stage/"files.jsonl")
        (stage/"manifest.json").write_text(json.dumps(info, indent=2, sort_keys=True)+"\n")
        for name in ("signatures.log","packages.txt","install.log","files.jsonl","manifest.json"):
            (stage/name).replace(dest/name)
        print(arch, "verified", info["files"], "file entries", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--arch", choices=TARGETS)
    parser.add_argument("--output", type=Path, default=DEFAULT.parent/"selfhost-apk")
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--plan", action="store_true")
    parser.add_argument("--ssh-only", action="store_true", help="verify only the offline Dropbear packages for one prepared Alpine root")
    args = parser.parse_args()
    if args.ssh_only and not args.arch:
        parser.error("--ssh-only requires --arch")
    root = args.output.resolve()
    root.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=root) as tmp:
        host = native_apk(DEFAULT/"packages", Path(tmp), root, offline=True)
        for arch in ([args.arch] if args.arch else BUILD_ARCHES):
            prepare(root, arch, host, args)


if __name__ == "__main__":
    main()
