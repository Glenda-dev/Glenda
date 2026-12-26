#!/usr/bin/env python3
"""Install signed Alpine tools on a disposable Glenda volume and verify their outputs."""
import argparse
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import shutil
import subprocess as sp
import sys
import tarfile
import tempfile
import time

from run import ApplicationFailure, Guest, TARGET, command, digest, inspect, require
from console import check_fixture_fsck, command_interval

sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools/selfhost"))
from packages import DEFAULT, INDEX, REPOS, acquire, native_apk, records, run, sources, verify

ARCHES = ("x86_64", "aarch64", "riscv64")
NAMES = "binutils musl-dev tcc gcc coreutils findutils diffutils grep sed tar file".split()
PROGRAMS = "addr2line ar as c++filt elfedit gprof ld ld.bfd nm objcopy objdump ranlib readelf size strings strip".split()
SCRIPT = Path(__file__).with_suffix(".sh")
DRIVER = "d22311854db5882afdd40fc0fd938632e599b5bc6ebd9a99a34530058cfe5bf6"


def programs(arch):
    return sorted(PROGRAMS + ([] if arch == "riscv64" else ["dwp"]))


def mirror(arch, cache, stage, offline):
    host = native_apk(DEFAULT / "packages", stage, stage, True)
    base, _ = sources(arch, stage / "source", DEFAULT / arch / "source")
    trust = stage / "trust"
    trust.mkdir()
    run("tar", "-xzf", base, "-C", trust, "./etc/apk/keys")
    apk = [*host, "--root", trust, "--arch", arch, "--no-network", "--no-cache",
           "--repositories-file", "/dev/null"]
    catalog = {}
    indexes = []
    for repo in REPOS:
        index = cache / repo / arch / INDEX
        index.parent.mkdir(parents=True, exist_ok=True)
        if not index.exists():
            shutil.copyfile(TARGET / "selfhost-apk" / repo / arch / INDEX, index)
        verify(apk, [index])
        indexes.append(index)
        for row in records(index):
            catalog[index.parent / f"{row['P']}-{row['V']}.apk"] = row
        apk.extend(["-X", index.parent.parent])
    urls = run(*apk, "fetch", "--recursive", "--url", "--simulate", *NAMES)
    selected = [Path(line) for line in urls.decode().splitlines()]
    versions = {}
    for path in selected:
        row = catalog[path]
        name = row["P"]
        require(row["A"] in (arch, "noarch") and name not in versions, "unexpected package")
        versions[name] = row["V"]
        source = TARGET / "selfhost-apk" / path.relative_to(cache)
        if not path.exists() and source.is_file():
            shutil.copyfile(source, path)
        acquire(cache, path, offline, int(row["S"]))
    require(set(NAMES) <= versions.keys(), "incomplete tool set")
    verify(apk, selected)
    package = next(path for path in selected if catalog[path]["P"] == "binutils")
    with tarfile.open(package, ignore_zeros=True) as archive:
        names = sorted(m.name[8:] for m in archive if re.fullmatch("usr/bin/[^/]+", m.name))
    require(names == programs(arch), f"update binutils coverage for {arch}: {names}")
    files = {"/opt/apk/" + p.relative_to(cache).as_posix(): p for p in indexes + selected}
    return files, {name: versions[name] for name in NAMES}


def large_layer(stage, arch, files, versions):
    from prepare_base import assemble
    from volume import STAGE, inspect as check_volume
    build = stage / "base"
    build.mkdir()
    evidence = build / "system"
    evidence.mkdir()
    base, _, _ = assemble(build, evidence, next((stage / "source").glob("*.tar.gz")),
                          arch, DEFAULT / "packages", True)
    payload = stage / "payload"
    for name, path in files.items():
        target = payload / name.removeprefix("/opt/")
        target.parent.mkdir(exist_ok=True, parents=True)
        shutil.copyfile(path, target)
    shutil.copyfile(SCRIPT, payload / SCRIPT.name)
    (payload / "apk/packages.txt").write_text("".join(f"{k}={v}\n" for k, v in versions.items()))
    tree = stage / "tree"
    tree.mkdir()
    packed, disk = stage / "root.tar", stage / "private.ext4"
    run("fakeroot", "sh", "-c", STAGE, "stage", base, tree, payload, packed, "no",
        stderr=sp.STDOUT)
    run("mke2fs", "-q", "-t", "ext4", "-b", "4096", "-J", "size=16", "-G", "2", "-i", "16384",
        "-E", "lazy_itable_init=0,lazy_journal_init=0", "-O", "^orphan_file,^metadata_csum_seed",
        "-L", "alp-" + arch, "-d", packed, disk, "4G", stderr=sp.STDOUT)
    disk.chmod(0o600)
    check_volume(disk, tree, argparse.Namespace(size=4))
    return disk


def memory(arch):
    # driver39 on aarch64 aborted at 8 GiB and completed both boots at 10 GiB.
    return 10240 if arch == "aarch64" else 8192


def launch(arch, image, disk, directory):
    from console import firmware, devices
    minimum = (11 if arch == "aarch64" else 10) << 20
    for _ in range(300):
        available = int(re.search(r"MemAvailable:\s+(\d+)", Path("/proc/meminfo").read_text())[1])
        if available >= minimum:
            break
        time.sleep(1)
    require(available >= minimum, f"need at least {minimum >> 20} GiB available")
    cmd = firmware(arch, image / "glenda.img", directory, 1)
    cmd[cmd.index("-m") + 1] = str(memory(arch))
    return cmd + devices(arch, disk)


PRODUCTS = ("dynamic", "static", "direct", "tiny", "with-debuglink", "libanswer.a")
STEPS = ("install", "build", "inspect", "profile", "tools", "negative")


def trial(args, stage):
    arch, out, image = args.arch, args.out, args.image.resolve()
    files, versions = mirror(arch, args.cache.resolve(), stage, args.offline)
    print(arch, "verified", len(files), "signed inputs", flush=True)
    disk = large_layer(stage, arch, files, versions)
    result = dict(arch=arch, image=args.image_sha256, versions=versions, programs=programs(arch),
                  script=digest(SCRIPT), inputs={name: digest(p) for name, p in files.items()},
                  layers=[], outputs={})
    failures = []
    for phase, steps in (("install", STEPS), ("reboot", ("reboot",))):
        require(digest(image / "glenda.img") == args.image_sha256, "boot image mismatch")
        boot = out / phase
        with Guest(arch, boot, disk, image=image, cmd_builder=launch) as guest:
            info = json.loads((boot / "launch.json").read_bytes())
            if not result["layers"]:
                result["layers"].append(info["layer"])
            require(info["layer"] == result["layers"][-1] and info["image"] == args.image_sha256,
                    "unexpected launch")
            command(guest, "uname -m", arch)
            for step in steps:
                try:
                    command(guest, f"sh -x /opt/binutils.sh {step}", f"PASS-{step}", timeout=480)
                except ApplicationFailure as exc:
                    failures.append(f"{step}: {exc}")
                    if step in ("install", "build"):
                        break
            command(guest, "sync", timeout=180)
            guest.expect("/ # ")
            guest.send("exit 0")
            guest.finish(180)
        with (boot / "fsck.log").open("wb") as log:
            sp.run(["e2fsck", "-fn", disk], stdout=log, stderr=sp.STDOUT, check=True)
        result["layers"].append(json.loads((boot / "result.json").read_bytes())["layer"])
        require(not failures, "\n".join(failures))
        db = inspect(disk, "/lib/apk/db/installed").decode()
        for name, version in versions.items():
            require(f"\nP:{name}\nV:{version}\n" in db, "wrong installed version " + name)
        require(inspect(disk, "/opt/binutils.sh") == SCRIPT.read_bytes(), "script mismatch")
        for name in PRODUCTS:
            data = inspect(disk, "/root/sample/" + name)
            saved = out / name
            if phase == "install":
                saved.write_bytes(data)
                result["outputs"][name] = sha256(data).hexdigest()
            require(data and saved.read_bytes() == data, "output mismatch " + name)
    (out / "report.json").write_text(json.dumps(result, indent=2) + "\n")


def replay(args):
    out, arch = args.out, args.arch
    result = json.loads((out / "report.json").read_bytes())
    require(result["arch"] == arch and result["image"] == args.image_sha256
            and result["script"] == digest(SCRIPT) and result["programs"] == programs(arch)
            and len(result["layers"]) == 3, "wrong report identity")
    with tempfile.TemporaryDirectory() as tmp:
        files, versions = mirror(arch, args.cache.resolve(), Path(tmp), True)
        require(versions == result["versions"] and
                {name: digest(path) for name, path in files.items()} == result["inputs"],
                "wrong package evidence")
    for n, (phase, steps) in enumerate((("install", STEPS), ("reboot", ("reboot",)))):
        boot = out / phase
        info = json.loads((boot / "launch.json").read_bytes())
        end = json.loads((boot / "result.json").read_bytes())
        raw = (boot / "serial.log").read_bytes()
        inputs = json.loads((boot / "input.json").read_bytes())
        require(info["image"] == args.image_sha256 and info["arch"] == arch
                and info["manifest"] == digest(args.image / "boot.index")
                and info["layer"] == result["layers"][n] and end["returncode"] == 0
                and end["layer"] == result["layers"][n+1] and end["serial"] == sha256(raw).hexdigest(),
                "inconsistent launch or disk chain")
        require(b"GLENDA:FLUSH status=0" in raw and b"GLENDA:ENVIRONMENT_REAPED" in raw
                and not re.search(rb"GLENDA:(FAIL|DENIED|BLOCK_ERROR)", raw), "shutdown")
        check_fixture_fsck((boot / "fsck.log").read_bytes(), arch)
        require(info["command"][info["command"].index("-m") + 1] == str(memory(arch)) and
                b"GLENDA:ROOT_DEVICE bytes=4294967296" in raw, "guest memory or root device")
        for text, marker in [("uname -m", arch), *[(f"sh -x /opt/binutils.sh {k}", "PASS-" + k)
                                                   for k in steps], ("sync", None)]:
            output, status = command_interval(inputs, raw, text)
            lines = output[:status.start()].splitlines()
            require(status[1] == "0" and (not marker or lines.count(marker) == 1), text)
            if marker == "PASS-profile":
                require(any(re.search(r"\b7\s+answer \[", x) for x in lines), "profile arc")
                require(any(".debug_info.dwo" in x and "PROGBITS" in x for x in lines)
                        == ("dwp" in programs(arch)), "split DWARF coverage")
            if marker == "PASS-build":
                require([x for x in lines if x.startswith("linked-")] ==
                        ["linked-dynamic", "linked-static", "linked-direct", "linked-tiny"],
                        "missing linked executable")
            if marker == "PASS-negative":
                require([x for x in lines if x.startswith("rejected-")] ==
                        ["rejected-as-1", "rejected-ld-1", "rejected-readelf-1", "rejected-ar-1",
                         "rejected-objdump-1", "rejected-diff-1", "rejected-grep-2", "rejected-tar-2"],
                        "unexpected negative case")
            if marker == "PASS-install":
                for path in result["inputs"]:
                    require(path + ": OK" in lines, "unsigned input " + path)
                for name, version in versions.items():
                    require(any(f"Installing {name} ({version})" in line for line in lines),
                            "missing installation " + name)
    for name in PRODUCTS:
        data = (out / name).read_bytes()
        require(sha256(data).hexdigest() == result["outputs"][name], "artifact hash")
        if name == "libanswer.a":
            require(data.startswith(b"!<arch>\n") and
                    sp.check_output(["ar", "t", out / name]) == b"both.o\n", "archive member")
            continue
        machine = dict(x86_64=62, aarch64=183, riscv64=243)[arch]
        require(data.startswith(b"\x7fELF\x02\x01") and int.from_bytes(data[18:20], "little") == machine,
                "wrong ELF machine")
        headers = sp.check_output(["readelf", "-lW", out / name])
        interpreter = f"/lib/ld-musl-{arch}.so.1".encode()
        dynamic = sp.check_output(["readelf", "-dW", out / name])
        if name == "static":
            require(b"INTERP" not in headers and b"(NEEDED)" not in dynamic, "static imports")
        else:
            require(interpreter in headers and b"(NEEDED)" in dynamic, "dynamic interpreter or imports")
    print(arch, "verified binutils", versions["binutils"], "and", len(PRODUCTS), "outputs")


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=ARCHES)
    parser.add_argument("image", type=Path)
    parser.add_argument("out", type=Path)
    parser.add_argument("--image-sha256", default=DRIVER)
    parser.add_argument("--cache", type=Path, default=TARGET / "apps-work/binutils-v325")
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--replay", action="store_true")
    args = parser.parse_args()
    require(digest(args.image / "glenda.img") == args.image_sha256, "boot image mismatch")
    if args.replay:
        return replay(args)
    args.out.mkdir(mode=0o700, parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory(dir=args.out.resolve()) as tmp:
        trial(args, Path(tmp))
    replay(args)


if __name__ == "__main__":
    main()
