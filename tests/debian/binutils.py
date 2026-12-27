#!/usr/bin/env python3
"""Check signed Debian binutils on a disposable Glenda volume, without a compiler."""
import argparse
from functools import partial
import hashlib
import io
import os
from pathlib import Path
import subprocess as sp
import sys
import tarfile
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = next(p for p in HERE.parents if (p/"tests/debian/check.py").is_file())
sys.path[:0] = [str(ROOT/"tests/debian"), str(ROOT/"tools/debian")]
import prepare
import check as c
from prepare_launch import private_copy
from console import require

ARTIFACTS = "original decorated stripped edited marker.o sample.a".split()


def sha(data):
    return hashlib.sha256(data).hexdigest()


def signed_hello(disk):
    # c.validate and payload checked this exact archive against signed metadata.
    data = c.debug(disk, "cat "+c.DEB)
    with tempfile.TemporaryDirectory() as tmp:
        archive = Path(tmp)/"hello.deb"
        archive.write_bytes(data)
        blob = sp.check_output(["ar", "p", archive, "data.tar.xz"])
    with tarfile.open(fileobj=io.BytesIO(blob), mode="r:xz") as tar:
        return sha(tar.extractfile("./usr/bin/hello").read())


def payload(args, info):
    deb = info["debian_arch"]
    index, trust = prepare.index(args, deb)
    require(all(info[k] == v for k, v in trust.items()), "source index mismatch")
    rows = prepare.closure(index, deb, ["cron", "dropbear-bin", "hello", "binutils"])
    require(all(rows[n]["Version"] == v for n, v in info["packages"].items()), "base versions")
    selection = {n: row for n, row in rows.items() if n not in info["packages"]}
    hello = selection["hello"]
    require(hello["SHA256"] == info["fixture"]["sha256"]
            and hello["Version"] == info["fixture"]["version"] and "binutils" in selection,
            "unexpected Debian fixture")
    files = prepare.download(args, {k: v for k, v in selection.items() if k != "hello"}, deb)
    inputs = {name+".deb": path.read_bytes() for name, path in files.items()}
    inputs["probe.sh"] = (HERE/"probe.sh").read_bytes()
    inputs["tools.sh"] = (ROOT/"tests/apps/binutils.sh").read_bytes()
    versions = {k: row["Version"] for k, row in selection.items()}
    inputs["packages"] = "".join(f"{k} {v}\n" for k, v in versions.items()).encode()
    checksums = "".join(f"{sha(data)}  {name}\n" for name, data in inputs.items())
    checksums += hello["SHA256"]+"  "+c.DEB+"\n"
    inputs["inputs.sha256"] = checksums.encode()
    return inputs, versions


def steps(phase, arch, hashes):
    names = ("install", "packages", "inspect", "write", "tools", "negative") if phase == "A" else (
        "packages", "reboot")
    yield "inputs", "sha256sum /opt/inputs.sha256", hashes["inputs.sha256"]+"  /opt/inputs.sha256", 0
    for name in names:
        command = "bash /opt/tools.sh tools" if name == "tools" else "bash /opt/probe.sh "+name
        if name == "inspect":
            command += " "+c.ARCH[arch][2]
        yield name, command, "PASS-"+name, 0
    yield "outputs", "cd /root/sample && sha256sum "+" ".join(ARTIFACTS), None, 0
    yield "sync", "sync", None, 0


def outputs(folder, arch, commands):
    raw = (folder/"serial.log").read_bytes()
    rows = c.read(folder/"input.json")
    text, rc = c.command_interval(rows[-3:-1], raw, c.wrapped(commands[-2][1]))
    listing = c.result(text[:rc.start()], None)
    files = {}
    for name in ARTIFACTS:
        path = folder/name
        digest = c.digest(path)
        require(listing.splitlines().count(f"{digest}  {name}") == 1, "guest digest "+name)
        files[name] = digest
        if name == "sample.a":
            require(sp.check_output(["ar", "t", path]) == b"marker.o\n"
                    and sp.check_output(["ar", "p", path, "marker.o"]) ==
                    (folder/"marker.o").read_bytes(), "archive member")
            continue
        data = path.read_bytes()
        require(data[:6] == b"\x7fELF\x02\x01" and int.from_bytes(data[18:20], "little")==c.ARCH[arch][1],
                "ELF machine "+name)
        if name != "marker.o":
            require(c.ARCH[arch][2].encode()+b"\0" in data, "interpreter "+name)
    require((folder/"edited").read_bytes()[7] == 9 and (folder/"original").read_bytes()[7] != 9
            and b"Glenda-binutils\n" in (folder/"decorated").read_bytes(), "ELF changes")
    return files


def run(args):
    os.umask(0o077)
    args.offline |= args.replay
    info = c.validate(args.arch, args.disk, True)
    inputs, versions = payload(args, info)
    original = signed_hello(args.disk)
    hashes = {k: sha(v) for k,v in inputs.items()}
    report = dict(arch=args.arch, source=info["initial_sha256"], release=info["release_sha256"],
                  index=info["index_sha256"], signers=info["signers"], inputs=hashes,
                  versions=versions, image=c.digest(args.image/"glenda.img"),
                  manifest=c.digest(args.image/"boot.index"), phases={})
    out = args.output
    if not args.replay:
        out.mkdir(mode=0o700, parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory() as tmp:
        disk = Path(tmp)/"private.ext4"
        if args.replay:
            saved = c.read(out/"report.json")
            initial = saved["initial"]
        else:
            c.copy_layer(args.disk, disk)
            private_copy(disk)
            for name, data in inputs.items():
                c.replace(disk, "/opt/"+name, data, "644", 0, exists=False)
            c.check_fs(disk, out/"initial.fsck")
            initial = c.digest(disk)
        c.verify_fs((out/"initial.fsck").read_bytes())
        before = report["initial"] = initial
        for phase in "AB":
            folder = out/phase
            commands = list(steps(phase, args.arch, hashes))
            if not args.replay:
                print("Boot", phase)
                private_copy(disk)
                with c.Guest(args.arch, folder, disk, args.image, cmd_builder=partial(c.launch, cpus=args.cpus),
                             cmdline=c.cmdline("A", False)) as guest:
                    c.boot_prompt(guest, "# ", 240)
                    c.execute(guest, commands)
                    guest.send("exit 0")
                    guest.finish(timeout=360)
                c.check_fs(disk, folder/"fsck.log")
                for name in ARTIFACTS:
                    (folder/name).write_bytes(c.debug(disk, "cat /root/sample/"+name))
            c.verify_fs((folder/"fsck.log").read_bytes())
            cmd = c.read(folder/"launch.json")["command"]
            require(cmd.count("-smp") == 1 and cmd[cmd.index("-smp")+1] == str(args.cpus),
                    "unexpected binutils CPU count")
            evidence = c.inspect(folder, "A", commands, args.arch, before, report["image"],
                                 report["manifest"], args.disk.stat().st_size, False)
            print(phase, evidence["checks"])
            require(set(evidence["checks"].values()) == {"pass"}, "failed checks")
            evidence["outputs"] = outputs(folder, args.arch, commands)
            require(evidence["outputs"]["original"] == original, "installed hello differs from signed deb")
            report["phases"][phase] = evidence
            before = evidence["after"]
            if not args.replay:
                require(before == c.digest(disk), "layer changed")
    require(report["phases"]["A"]["outputs"] == report["phases"]["B"]["outputs"], "reboot mismatch")
    report["status"] = "pass"
    if args.replay:
        require(saved == report, "replay mismatch")
    else:
        c.record(out/"report.json", report)
    print("PASS", out)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("arch", choices=c.ARCH)
    for option in ("disk", "image", "output"):
        p.add_argument("--"+option, type=Path, required=True)
    p.add_argument("--dest", type=Path, default=ROOT/"target/debian/binutils")
    p.add_argument("--mirror", default="https://deb.debian.org/debian")
    p.add_argument("--offline", action="store_true")
    p.add_argument("--replay", action="store_true")
    p.add_argument("--cpus", type=int, choices=(1, 2, 4, 8), default=1)
    run(p.parse_args())
