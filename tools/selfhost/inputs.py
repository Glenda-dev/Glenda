#!/usr/bin/env python3
"""Refresh external dependencies for a previously published Glenda commit.

Export no Glenda source or binary. The guest must obtain the exact commit
independently. Include only external sources and three or four static LLGo compilers.
The build host needs the project's populated Cargo and Go caches, the locked
LLGo and EDK2 archives, and the signed mirror prepared by packages.py.
"""
import argparse
import hashlib
import json
import re
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib

sys.dont_write_bytecode = True
from verify_inputs import ARCHES, FOUR_ARCHES, validate
from packages import DEFAULT, TARGETS, verify
from prepare_base import native_apk
from rootfs import require, run, sha, sources

ROOT = DEFAULT.parents[1]
TARGET = DEFAULT.parent
OUTPUT = TARGET/"selfhost-inputs"
REV = "36993b18d86e4b77221249972831fdeec2773038"
LLGO_SHA = "c9d188d858d0da3d673144287e67a9fb225ee36b66a429f87118722d6abe0a14"
EDK_SHA = "3c1eb08dcd7e466cbd36776a40f588bcf9167ee99d77058a7125aebe03ed6d14"
NETWORK = "services/network/network/Cargo.toml"
EXCLUDED = {".pem",".der",".key",".p12",".seed",".o",".a",".rlib",".elf",".so",".exe",".wasm",".bin"}
CARGO_CONFIG = """
[net]
offline = true

[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "../vendor"
"""


def project(stage, commit):
    """Read the committed project only in a private dependency-resolution tree."""
    require(re.fullmatch("[0-9a-f]{40}", commit), "expected full commit ID")
    require(run("git", "cat-file", "-t", commit, cwd=ROOT).strip() == b"commit", "not a Git commit")
    archive = stage/"project.tar"
    run("git", "archive", "--format=tar", "-o", archive, commit, cwd=ROOT)
    src = stage/"src"
    with tarfile.open(archive) as tar:
        tar.extractall(src, filter="data")
    require(not (src/"target").exists(), "build directory committed")
    return src


def guest_packages(src, arches):
    """Select the Linux product's Go adapters, including its execution bootstrap."""
    modules = None
    for arch in arches:
        preset = tomllib.loads((src/f"config/{arch}-alpine.toml").read_text())
        selected = preset["modules"]
        require(preset["product"]["targets"] == [arch] and set(selected.values()) == {"kernel"},
                "unexpected Linux product")
        require(modules is None or modules == selected, "Linux module sets differ between targets")
        modules = selected
    require(modules and len(modules) == 24, "unexpected Linux module set")
    workspace = tomllib.loads((src/"Glenda.toml").read_text())["workspace"]["members"]
    packages = {}
    for member in workspace:
        require(re.fullmatch(r"(services|drivers)/[a-z0-9_-]+/[a-z0-9_-]+", member),
                "invalid workspace member")
        package = tomllib.loads((src/member/"Glenda.toml").read_text())
        name = package["package"]["name"]
        require(name not in packages, "duplicate workspace package")
        packages[name] = (member, package)
    targets = []
    for name in modules:
        require(name in packages, "unknown Linux module: " + name)
        member, package = packages[name]
        if "driver" in package:
            require(package["driver"]["language"] == "cpp", "unexpected driver language")
            continue
        require(package["service"]["language"] == "go", "unexpected service language")
        # tools/llgo/build.sh compiles execution itself, even when the separate
        # Native execution adapter is present in the same checkout.
        path = member if name == "execution" else member + "/guest"
        require((src/path).is_dir(), "missing Go adapter: " + path)
        targets.append("./" + path)
    require(len(targets) == 22, "unexpected Go module set")
    return sorted(targets)


def llgo(stage, out, arches=ARCHES):
    archive = TARGET/f"host/llgo/{REV}.tar.gz"
    require(sha(archive) == LLGO_SHA, "LLGo source differs from pin")
    with tarfile.open(archive) as tar:
        tar.extractall(stage, filter="data")
    source = stage/("llgo-"+REV)
    info = out/"llgo"
    info.mkdir(parents=True)
    (info/"revision").write_text(REV+"\n")
    (info/(archive.name+".sha256")).write_text(f"{LLGO_SHA}  {archive.name}\n")
    shutil.copyfile(source/"go.sum", info/"go.sum")
    env = dict(os.environ, GOWORK="off", GOPROXY="off", GOTOOLCHAIN="local", CGO_ENABLED="0",
               GOOS="linux", GOCACHE=str(TARGET/"selfhost-apk"/"go-cache"), GOTMPDIR=str(stage), GOFLAGS="",
               GOENV="off", GOMAXPROCS="4")
    def go(*args, cwd=source):
        return subprocess.check_output(["go", *args], cwd=cwd, env=env).decode().strip()

    require(go("mod", "verify") == "all modules verified", "unverified LLGo modules")
    result = dict(revision=REV, source_sha256=LLGO_SHA, go_sum_sha256=sha(source/"go.sum"),
                  compiler=go("version"), builds={})
    for arch, target in arches.items():
        env["GOARCH"] = target
        binary = out/arch/"llgo"
        binary.parent.mkdir()
        flags = ["-buildvcs=false", "-trimpath", "-mod=readonly"]
        go("build", *flags, "-o", binary, "./cmd/llgo")
        data = binary.read_bytes()
        require(data[:6] == b"\x7fELF\x02\x01" and int.from_bytes(data[18:20],"little") == TARGETS[arch][0]
                and b"INTERP" not in run("readelf","-l",binary), "wrong LLGo executable")
        result["builds"][arch] = dict(sha256=sha(binary), goarch=target, goos="linux",
                                      cgo_enabled=False, flags=flags, package="./cmd/llgo")
        print(arch, "LLGo bootstrap ready", flush=True)
    env["GOMODCACHE"] = str(stage/"empty-mod-cache")
    src = stage/"src"
    targets = guest_packages(src, arches)
    for arch, target in arches.items():
        env["GOARCH"] = target
        deps = go("list", "-mod=readonly", "-tags=glendaguest", "-deps", "-f",
                  "{{if not .Standard}}{{.ImportPath}}{{end}}", *targets, cwd=src)
        require(set(deps.split()) == {"glenda"+name[1:] for name in targets}, "extra Go imports")
    result["guest_packages"] = targets
    return result


def edk(out):
    # The complete upstream archive also carries prebuilt utilities and test
    # keys. Keep only the directories consumed by tools/prepare-genfw.sh.
    archive = TARGET/"host/tools/edk2.tar.gz"
    require(sha(archive) == EDK_SHA, "EDK II source differs from pin")
    with tarfile.open(archive) as tar:
        for member in tar:
            name = member.name.removeprefix("edk2-edk2-stable202611/")
            if member.isfile() and name.startswith(("BaseTools/Source/C/", "MdePkg/Include/")):
                require(".." not in Path(name).parts, "unexpected EDK II path")
                dest = out/name
                dest.parent.mkdir(parents=True, exist_ok=True)
                dest.write_bytes(tar.extractfile(member).read())
    require((out/"BaseTools/Source/C/GenFw/GNUmakefile").is_file(), "missing GenFw source")
    return dict(revision="edk2-stable202611", source_sha256=EDK_SHA)


def standard_library(stage, vendor, arches=ARCHES, repo=TARGET/"selfhost-apk"):
    """Authenticate each rust-src package and merge its locked dependency sources."""
    host = native_apk(DEFAULT/"packages", stage, stage, True)
    provenance = {}
    for arch in arches:
        row = json.loads((repo/arch/"manifest.json").read_text())["packages"]["rust-src"]
        package = repo/row["path"]
        require(package.parent == repo/"main"/arch and sha(package) == row["sha256"], "rust-src identity")
        trust = stage/arch
        trust.mkdir()
        archive, _ = sources(arch, trust/"source", DEFAULT/arch/"source")
        run("tar","-xzf",archive,"-C",trust,"./etc/apk/keys")
        verify([*host,"--root",trust,"--arch",arch,"--no-network","--no-cache",
                "--repositories-file","/dev/null"], [package])
        prefix = "usr/src/rust/library/"
        with tarfile.open(package, ignore_zeros=True) as tar:
            lock = tar.extractfile(prefix+"Cargo.lock").read()
            if arch == "aarch64":
                for member in tar:
                    if not member.isfile() or not member.name.startswith(prefix+"vendor/"):
                        continue
                    relative = member.name.removeprefix(prefix+"vendor/")
                    require(".." not in Path(relative).parts and not relative.startswith("/"), "bad crate")
                    path = vendor/relative
                    if not path.exists():
                        path.parent.mkdir(parents=True, exist_ok=True)
                        path.write_bytes(tar.extractfile(member).read())
                (stage/"std.lock").write_bytes(lock)
            require((stage/"std.lock").read_bytes() == lock, "rust-src lock mismatch")
        provenance[arch] = dict(version=row["version"], sha256=row["sha256"],
                                lock_sha256=hashlib.sha256(lock).hexdigest())
    return provenance


def rust(stage, out, arches=ARCHES, repo=TARGET/"selfhost-apk"):
    src, vendor = stage/"src", out/"vendor"
    run("cargo", "vendor", "--offline", "--locked", "--versioned-dirs", "--sync", NETWORK,
        vendor, cwd=src, stderr=subprocess.PIPE)
    packages = standard_library(stage, vendor, arches, repo)
    expected = {}
    for path in (src/"Cargo.lock", (src/NETWORK).with_name("Cargo.lock"), stage/"std.lock"):
        for item in tomllib.loads(path.read_text())["package"]:
            if "source" in item:
                key = item["name"]+"-"+item["version"]
                require(expected.setdefault(key,item["checksum"]) == item["checksum"], "crate conflict")
    require({p.name for p in vendor.iterdir()} == expected.keys(), "different vendored crate set")
    removed = []
    for name, digest in expected.items():
        crate = vendor/name
        path = crate/".cargo-checksum.json"
        checks = json.loads(path.read_text())
        require(checks["package"] == digest, "crate digest mismatch")
        changed = False
        for file, checksum in list(checks["files"].items()):
            entry = crate/file
            require(entry.resolve().is_relative_to(crate) and not entry.is_symlink()
                    and sha(entry) == checksum, "modified crate source")
            # Drop test key fixtures and prebuilt WASI objects unused by these targets.
            if entry.suffix in EXCLUDED:
                entry.unlink()
                del checks["files"][file]
                removed.append(name+"/"+file)
                changed = True
        if changed:
            path.write_text(json.dumps(checks, sort_keys=True, separators=(",",":")))
    (out/"bootstrap/cargo-config.toml").write_text(CARGO_CONFIG)
    (stage/"vendor").symlink_to(vendor, target_is_directory=True)
    config = src/".cargo/config.toml"
    original = config.read_bytes()
    config.write_bytes(original+CARGO_CONFIG.encode())
    try:
        for manifest in ("Cargo.toml", NETWORK):
            run("cargo", "metadata", "--frozen", "--format-version=1", "--manifest-path", manifest, cwd=src)
    finally:
        config.write_bytes(original)
    return dict(crates=len(expected), rust_src=packages, omitted=sorted(removed))


def inventory(out, arches=ARCHES):
    rows = []
    for entry in sorted(out.rglob("*")):
        name = entry.relative_to(out)
        require((name.parts[0] == "vendor" or "target" not in name.parts) and ".git" not in name.parts, "unexpected generated directory " + str(name))
        if entry.is_dir():
            continue
        require(not entry.is_symlink(), "unexpected external input link")
        require(entry.suffix.lower() not in EXCLUDED and entry.is_file(), "forbidden artifact "+str(name))
        data = entry.read_bytes()
        if data.startswith(b"\x7fELF"):
            require(name.as_posix() in {"bootstrap/"+a+"/llgo" for a in arches}, "unexpected executable")
        require(not data.startswith(b"!<arch>\n"), "non-source artifact")
        for kind in (b"", b"RSA ", b"EC ", b"OPENSSH ", b"ENCRYPTED "):
            require(b"-----BEGIN "+kind+b"PRIVATE KEY-----" not in data
                    or b"-----END "+kind+b"PRIVATE KEY-----" not in data, "key in source tree")
        row = dict(path=name.as_posix(), sha256=hashlib.sha256(data).hexdigest(), bytes=len(data),
                   mode=oct(entry.lstat().st_mode & 0o777))
        rows.append(row)
    with (out/"files.jsonl").open("w") as stream:
        for row in rows:
            print(json.dumps(row, separators=(",",":")), file=stream)
    return sha(out/"files.jsonl")


def publish(source, dest, marker):
    require(not dest.is_symlink() and (not dest.exists() or (dest/marker).is_file()),
            "refusing to replace an unrelated output")
    with tempfile.TemporaryDirectory(dir=dest.parent) as tmp:
        old = Path(tmp)/"old"
        if dest.exists():
            dest.rename(old)
        try:
            source.rename(dest)
        except OSError:
            if old.exists():
                old.rename(dest)
            raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--commit", required=True, help="published full Git commit to be cloned in the guest")
    parser.add_argument("--output", type=Path, default=OUTPUT,
                        help="private external inputs under target, use a separate tree for each active build")
    parser.add_argument("--repo", type=Path, default=TARGET/"selfhost-apk",
                        help="verified Alpine mirror prepared by packages.py")
    parser.add_argument("--four-targets", action="store_true", help="add a LoongArch64 builder and rust-src")
    args = parser.parse_args()
    arches = FOUR_ARCHES if args.four_targets else ARCHES
    output = args.output.absolute()
    require(output != TARGET and output.is_relative_to(TARGET) and output.resolve() == output,
            "input output directory must be under target")
    output.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=output.parent) as tmp:
        stage = Path(tmp)
        out = stage/"payload"
        src = project(stage, args.commit)
        meta = dict(format="glenda-selfhost-3" if args.four_targets else "glenda-selfhost-2", commit=args.commit,
                    locks={name:sha(src/name) for name in ("Cargo.lock","services/network/network/Cargo.lock",
                                                          "go.mod","go.sum")})
        meta["llgo"] = llgo(stage, out/"bootstrap", arches)
        meta["edk2"] = edk(out/"bootstrap/edk2")
        meta["rust"] = rust(stage, out, arches, args.repo.resolve())
        meta["files_sha256"] = inventory(out, arches)
        (out/"manifest.json").write_text(json.dumps(meta, indent=2, sort_keys=True)+"\n")
        (out/".glenda-generated").touch()
        validate(out, args.commit, src, four_targets=args.four_targets)
        publish(out, output, ".glenda-generated")
        print("commit", args.commit, meta["rust"]["crates"], "crates", "manifest", sha(output/"manifest.json"))


if __name__ == "__main__":
    main()
