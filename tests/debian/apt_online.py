#!/usr/bin/env python3
"""Online Debian main APT acquisition, package install and same-volume reboot."""
import argparse
import hashlib
import io
import lzma
import os
from pathlib import Path
import re
import subprocess as sp
import sys
import tarfile
import tempfile

sys.dont_write_bytecode = True
import check as c
from prepare_launch import private_copy
from console import require

REPO = "https://deb.debian.org/debian"
KEYRING = "/usr/share/keyrings/debian-archive-keyring.gpg"
APT = ("apt-get -q -o Acquire::Languages=none -o Acquire::ForceIPv4=true "
       "-o Acquire::https::Verify-Peer=true -o Acquire::https::Verify-Host=true "
       "-o Acquire::https::AllowRedirect=false -o APT::Get::AllowUnauthenticated=false ")
DEB = "/var/cache/apt/archives/tree_*.deb"


def steps(phase, info):
    arch, deb = info["arch"], info["debian_arch"]
    suite = c.codename(arch)
    prefix = f"/var/lib/apt/lists/deb.debian.org_debian_dists_{suite}_"
    release = prefix + "InRelease"
    packages = prefix + f"main_binary-{deb}_Packages"
    yield "machine", "uname -m", arch, 0
    yield "debian", "cat /etc/debian_version", re.escape(info["version"]), 0
    yield "architecture", "dpkg --print-architecture", deb, 0
    yield "apt", "apt-get --version | head -1", re.escape(f"apt {info['packages']['apt']} ({deb})"), 0
    if phase == "A":
        yield "fresh", (f"test ! -e /usr/bin/tree && ! dpkg-query -W tree 2>/dev/null && "
                        f"test ! -e {release} && test ! -e {packages} && test ! -e {DEB}"), "", 0
        yield "source", "cat /etc/apt/sources.list", re.escape(f"deb {REPO} {suite} main"), 0
        yield "update", APT + "-o APT::Update::Error-Mode=any update", r"Fetched .*", 0
        yield "signature", f"sqv --keyring={KEYRING} --output=/run/apt-release --cleartext {release}", None, 0
        yield "origin", "grep -Fx 'Origin: Debian' /run/apt-release", "Origin: Debian", 0
        yield "suite", f"grep -Fx 'Codename: {suite}' /run/apt-release", f"Codename: {suite}", 0
        yield "download", APT + "-y --no-install-recommends --download-only install tree", r"Fetched .*", 0
        yield "archive", f"cp {DEB} /root/apt-tree.deb && sha256sum /root/apt-tree.deb", None, 0
        yield "install", APT + "-y --no-install-recommends install tree", r"Setting up tree .*", 0
    yield "metadata", f"sha256sum {release} {packages}", None, 0
    yield "package", "dpkg-query -W -f='${Status} ${Version} ${Architecture}\\n' tree", None, 0
    yield "audit", "dpkg --audit", "", 0
    yield "binary", "sha256sum /usr/bin/tree", None, 0
    yield "version", "tree --version", r"tree v[0-9].*", 0
    yield "execute", "tree -fi --noreport /etc/apt/sources.list.d", "/etc/apt/sources.list.d", 0
    yield "sync", "sync", "", 0


def sha(data):
    return hashlib.sha256(data).hexdigest()


def authenticate(out, info):
    signed = sp.run(["gpgv", "--keyring", KEYRING, "--status-fd", "2", "--output", "-", out/"InRelease"],
                    capture_output=True, check=True, text=True)
    signers = re.findall(r"^\[GNUPG:\] VALIDSIG ([0-9A-F]+) ", signed.stderr, re.M)
    suite, deb = c.codename(info["arch"]), info["debian_arch"]
    lines = signed.stdout.splitlines()
    require(signers and "Origin: Debian" in lines and f"Codename: {suite}" in lines, "wrong Debian release")
    digest, size = re.findall(r"^ ([a-f0-9]{64})\s+(\d+) main/binary-" + deb + r"/Packages$", signed.stdout, re.M)[0]
    raw = lzma.decompress((out/"Packages.xz").read_bytes())
    require(len(raw) == int(size) and sha(raw) == digest, "signed index mismatch")
    entry, = [row for row in raw.split(b"\n\n") if row.startswith(b"Package: tree\n")]
    fields = dict(re.findall(r"^(Architecture|Version|SHA256|Size|Filename): (.+)$", entry.decode(), re.M))
    archive = out/"tree.deb"
    require(fields["Architecture"] == deb and fields["Filename"].startswith("pool/main/t/tree/")
            and fields["SHA256"] == c.digest(archive) and int(fields["Size"]) == archive.stat().st_size,
            "archive differs from signed repository")
    blob = sp.check_output(["ar", "p", archive, "data.tar.xz"])
    with tarfile.open(fileobj=io.BytesIO(blob), mode="r:xz") as tar:
        elf = tar.extractfile("./usr/bin/tree").read()
    require(elf[:6] == b"\x7fELF\x02\x01" and int.from_bytes(elf[18:20], "little") == info["machine"],
            "wrong tree ELF")
    return dict(suite=suite, arch=deb, release=c.digest(out/"InRelease"), signers=signers, packages=digest,
                package=fields, binary=sha(elf))


def acquire(out, disk, info):
    base = "/var/lib/apt/lists/deb.debian.org_debian_dists_" + c.codename(info["arch"]) + "_"
    (out/"InRelease").write_bytes(c.debug(disk, "cat " + base + "InRelease"))
    raw = c.debug(disk, "cat " + base + "main_binary-" + info["debian_arch"] + "_Packages")
    (out/"Packages.xz").write_bytes(lzma.compress(raw, preset=1))
    (out/"tree.deb").write_bytes(c.debug(disk, "cat /root/apt-tree.deb"))


def inspect(folder, steps, trust):
    raw = (folder/"serial.log").read_bytes()
    commands = c.read(folder/"input.json")
    bodies = {}
    for i, (key, cmd, _, _) in enumerate(steps):
        text, match = c.command_interval(commands[i:i+2], raw, c.wrapped(cmd))
        bodies[key] = c.result(text[:match.start()], None)
    version, deb = trust["package"]["Version"], trust["arch"]
    url = REPO + " " + trust["suite"]
    if "update" in bodies:
        for key, fragment in [("update", f"{url} InRelease"), ("update", f"{url}/main {deb} Packages"),
                              ("download", f"{url}/main {deb} tree {deb} {version}")]:
            require(re.search(r"^Get:\d+ " + re.escape(fragment) + r" \[", bodies[key], re.M), "missing HTTPS " + key)
        for key in ("update", "download", "install"):
            require(not re.search(r"^(?:W:|E:|Err:|Warning:|Error:|Notice:|dpkg: error:)", bodies[key], re.M),
                    "package manager warning or error")
        require(bodies["archive"] == trust["package"]["SHA256"] + "  /root/apt-tree.deb" and
                f"Setting up tree ({version})" in bodies["install"], "unexpected package transaction")
    require(bodies["package"] == f"install ok installed {version} {deb}" and
            bodies["binary"] == trust["binary"] + "  /usr/bin/tree" and
            [x.split()[0] for x in bodies["metadata"].splitlines()] == [trust["release"], trust["packages"]],
            "wrong installed package or index")


def run(args):
    os.umask(0o077)
    info = c.validate(args.arch, args.disk, True)
    require("tree" not in info["packages"], "tree already installed")
    out = args.output
    report = dict(arch=args.arch, source=info["initial_sha256"], debian=info["version"], apt=info["packages"]["apt"],
                  image=c.digest(args.image/"glenda.img"), manifest=c.digest(args.image/"boot.index"), phases={})
    before = report["source"]
    if not args.replay:
        out.mkdir(mode=0o700, parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
        disk = Path(tmp)/"private.ext4"
        if not args.replay:
            c.copy_layer(args.disk, disk)
            c.check_fs(disk, out/"initial.fsck")
        c.verify_fs((out/"initial.fsck").read_bytes())
        for phase in "AB":
            folder = out/phase
            commands = list(steps(phase, info))
            if not args.replay:
                private_copy(disk)
                print("Boot", args.arch, phase, flush=True)
                with c.Guest(args.arch, folder, disk, args.image, cmd_builder=c.launch,
                             cmdline=c.cmdline("A", False)) as guest:
                    c.boot_prompt(guest, "# ", 240)
                    c.execute(guest, commands)
                    guest.send("exit 0")
                    guest.finish(timeout=360)
                c.check_fs(disk, folder/"fsck.log")
            c.verify_fs((folder/"fsck.log").read_bytes())
            proof = c.inspect(folder, "A", commands, args.arch, before, report["image"],
                              report["manifest"], args.disk.stat().st_size, False)
            failed = {k:v for k,v in proof["checks"].items() if v != "pass"}
            require(not failed, f"failed {phase} checks {failed}")
            if phase == "A":
                if not args.replay:
                    acquire(out, disk, info)
                report["repository"] = authenticate(out, info)
            inspect(folder, commands, report["repository"])
            if not args.replay:
                require(c.digest(disk) == proof["after"] and
                        sha(c.debug(disk, "cat /usr/bin/tree")) == report["repository"]["binary"], "disk changed")
            report["phases"][phase] = proof
            before = proof["after"]
    require(c.digest(args.disk) == report["source"] and report["phases"]["A"]["serial"] != proof["serial"],
            "changed source or repeated boot")
    report["status"] = "pass"
    if args.replay:
        require(c.read(out/"report.json") == report, "replay differs")
    else:
        c.record(out/"report.json", report)
    print("PASS", args.arch)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=c.ARCH)
    for name in ("image", "disk", "output"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--replay", action="store_true")
    run(parser.parse_args())
