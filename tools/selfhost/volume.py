#!/usr/bin/env python3
"""Stage a new large Alpine root for Glenda without booting target programs.

The default stages /opt/apk/{main,community} and /opt/apk/packages.txt for
guest installation. --preinstall is an offline development convenience.
A private <output>.credentials.json sidecar holds the fresh login fixture.
"""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

sys.dont_write_bytecode = True
from packages import DEFAULT, TARGETS, resolve, verify, tool_names, tool_paths
from prepare_base import assemble, packages
from rootfs import require, run, sha, sources

# Keep numeric owners in a single fakeroot session. All programs here are
# native host tools. The archive is exactly the signed Alpine base assembly.
STAGE = """
set -eu
base=$1 root=$2 payload=$3 output=$4 install=$5
shift 5
umask 022
tar --numeric-owner --same-owner --same-permissions --xattrs -xf "$base" -C "$root"
cp -a --no-preserve=ownership "$payload/." "$root/opt/"
if [ "$install" = yes ]; then
    "$@"
fi
tar --numeric-owner --xattrs -cf "$output" -C "$root" .
"""


def mirror(repo, arch, root, apk, *, linux=False):
    """Recompute selection with the verified host solver and Mini keys."""
    info, _ = resolve(repo, arch, apk, True, linux=linux)
    saved = json.loads((repo/arch/"manifest.json").read_bytes())
    for key in ("arch", "indexes", "native_apk_sha256"):
        require(saved[key] == info[key], "unexpected repository manifest")
    # The retained inventory always describes the full Glenda mirror.
    require(saved["tools"] == tool_names(arch), "unexpected tool inventory")
    full = [name+"="+saved["packages"][name]["version"] for name in saved["tools"]]
    require((repo/arch/"packages.txt").read_text().splitlines() == full, "tool list mismatch")
    paths = []
    for name, row in info["packages"].items():
        path = repo/row["path"]
        require(row | {"sha256":sha(path)} == saved["packages"].get(name), "package digest mismatch")
        paths.append(path)
    verify(apk, paths)
    tools = [name+"="+info["packages"][name]["version"] for name in info["tools"]]
    for source in paths + [repo/name for name in info["indexes"]]:
        target = root/source.relative_to(repo)
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(source, target)
    (root/"packages.txt").write_text("\n".join(tools)+"\n")
    return tools, info["packages"]


def inspect(disk, root, args):
    inspect_bytes(disk, root, args.size << 30)


def inspect_bytes(disk, root, size_bytes):
    run("e2fsck", "-fn", disk, stderr=subprocess.STDOUT)
    require(disk.stat().st_size == size_bytes, "wrong volume size")
    def debug(command):
        return run("debugfs", "-R", command, disk, stderr=subprocess.PIPE)
    for path in ("etc/inittab", "lib/apk/db/installed", "opt/apk/packages.txt"):
        require(debug("cat /"+path) == (root/path).read_bytes(), "disk file mismatch")
    for path, uid, gid in (("home/glenda",1000,1000), ("etc/shadow",0,42), ("bin/bbsuid",0,0)):
        require(re.search(rf"User:\s+{uid}\s+Group:\s+{gid}\s", debug("stat /"+path).decode()),
                "owner mismatch")
    with disk.open("rb") as stream:
        stream.seek(1024)
        sb = stream.read(1024)
    require(int.from_bytes(sb[24:28], "little") == 2 and sb[372] == 1, "block or flex group size")
    require(b"Size: 16777216" in debug("stat <8>"), "journal size")


def build(stage, args):
    arch = args.arch
    evidence = stage/"system"
    evidence.mkdir(mode=0o700)
    archive, _ = sources(arch, stage/"source", DEFAULT/arch/"source")
    base, _, meta = assemble(stage, evidence, archive, arch, DEFAULT/"packages", True)
    host = stage/"host/usr"
    trust = stage/"trust"
    policy = ["--arch", arch, "--no-network", "--no-cache", "--repositories-file", "/dev/null"]
    env = ["env", f"LD_LIBRARY_PATH={host}/lib"]
    verify_cmd = [*env, host/"bin/apk", "--root", trust, *policy]
    payload = stage/"payload"
    tools, expected = mirror(args.repo.resolve(), arch, payload/"apk", verify_cmd, linux=args.linux)
    if args.extra:
        require(args.extra.is_dir() and not args.extra.is_symlink()
                and not stage.is_relative_to(args.extra.resolve()), "invalid extra tree")
        shutil.copytree(args.extra, payload/"work", symlinks=True)
    root = stage/"large"
    root.mkdir()
    packed = stage/"large.tar"
    install = [host/"bin/apk", "--root", root, *policy, "-X", root/"opt/apk/main", "-X", root/"opt/apk/community",
               "add", "--no-scripts", "--no-commit-hooks", *tools]
    run(*env, "fakeroot", "sh", "-c", STAGE, "stage", base, root, payload, packed,
        "yes" if args.preinstall else "no", *install, stderr=subprocess.STDOUT)
    installed = packages(root)
    if args.preinstall:
        require(all(installed.get(k) == row["version"] for k,row in expected.items()),
                "incomplete toolchain")
        tool_paths(root, arch)
    else:
        require(installed == meta["packages"], "unexpected preinstalled packages")
    disk = stage/"root.ext4"
    run("mke2fs", "-q", "-t", "ext4", "-b", "4096", "-J", "size=16", "-G", "2", "-i", "16384",
        "-E", "lazy_itable_init=0,lazy_journal_init=0", "-O", "^orphan_file,^metadata_csum_seed",
        "-L", "alp-"+arch, "-d", packed, disk, f"{args.size}G", stderr=subprocess.STDOUT)
    disk.chmod(0o600)
    inspect(disk, root, args)
    return disk, evidence/"credentials.json"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=TARGETS)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--repo", type=Path, default=DEFAULT.parent/"selfhost-apk")
    parser.add_argument("--size", type=int, choices=(4,6,8), default=4, help="volume size in GiB")
    parser.add_argument("--extra", type=Path, help="input tree for /opt/work, preserving symlinks")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--preinstall", action="store_true", help="install packages offline on host")
    mode.add_argument("--linux", action="store_true", help="stage only Linux build tools for guest installation")
    args = parser.parse_args()
    output = args.output.absolute()
    credentials = output.with_name(output.name+".credentials.json")
    require(not any(p.exists() or p.is_symlink() for p in (output, credentials)), "output exists")
    with tempfile.TemporaryDirectory(dir=output.parent) as tmp:
        disk, secret = build(Path(tmp), args)
        os.link(secret, credentials)
        try:
            os.link(disk, output)
        except OSError:
            credentials.unlink()
            raise
    print(args.arch, args.size, "GiB", "preinstalled" if args.preinstall else "staged", "fsck passed")


if __name__ == "__main__":
    main()
