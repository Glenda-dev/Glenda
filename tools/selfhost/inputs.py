#!/usr/bin/env python3
"""Refresh target/selfhost-inputs from local, locked sources for --extra.

Glenda sources and vendored Rust dependencies stay separate from the three
statically linked third-party LLGo compilers. Never copy target/ as a tree.
The build host needs the project's populated Cargo and Go caches, the locked
LLGo and EDK2 archives, and the signed mirror prepared by packages.py.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib

sys.dont_write_bytecode = True
from packages import DEFAULT, TARGETS, verify
from prepare_base import native_apk
from rootfs import require, run, sha, sources

ROOT = DEFAULT.parents[1]
TARGET = DEFAULT.parent
OUTPUT = TARGET/"selfhost-inputs"
REV = "36993b18d86e4b77221249972831fdeec2773038"
LLGO_SHA = "c9d188d858d0da3d673144287e67a9fb225ee36b66a429f87118722d6abe0a14"
EDK_SHA = "3c1eb08dcd7e466cbd36776a40f588bcf9167ee99d77058a7125aebe03ed6d14"
ARCHES = {"aarch64":"arm64", "riscv64":"riscv64", "x86_64":"amd64"}
NETWORK = "services/network/network/Cargo.toml"
SOURCES = ("Cargo.toml Cargo.lock Glenda.toml CMakeLists.txt go.mod go.sum .cargo/config.toml "
           "boot config drivers interfaces kernel libs runtime services tools/cpp tools/idl "
           "tools/xtask tools/llgo tools/prepare-genfw.sh tools/selfhost").split()
EXTENSIONS = {".rs",".toml",".go",".mod",".sum",".lock",".S",".c",".cpp",".h",".hpp",
              ".txt",".idl",".tsv",".sha256",".ld",".map",".sh",".py"}
EXCLUDED = {".pem",".der",".key",".p12",".seed",".o",".a",".rlib",".elf",".so",".exe",".wasm",".bin"}
CARGO_CONFIG = """
[net]
offline = true

[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "../vendor"
"""


def project(src):
    files = run("git", "ls-files", "-z", "--cached", "--others", "--exclude-standard",
                "--", *SOURCES, cwd=ROOT).decode().split("\0")
    hashes = {}
    for name in sorted(set(files)-{""}):
        path = ROOT/name
        if not path.exists() or path.suffix not in EXTENSIONS:
            continue
        if path.suffix == ".txt" and path.name != "CMakeLists.txt":
            continue
        require(path.resolve().is_relative_to(ROOT) and path.resolve().relative_to(ROOT).as_posix() in files
                and path.resolve().suffix in EXTENSIONS and path.is_file()
                and "target" not in Path(name).parts, "unexpected source link or build input")
        dst = src/name
        dst.parent.mkdir(parents=True, exist_ok=True)
        if path.is_symlink():
            require(not os.path.isabs(os.readlink(path)), "absolute source link")
            dst.symlink_to(os.readlink(path))
        else:
            shutil.copyfile(path, dst)
            dst.chmod(0o755 if path.stat().st_mode & 0o111 else 0o644)
        hashes[name] = sha(path)
    return hashes


def llgo(stage, out):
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
    for arch, target in ARCHES.items():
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
    src = out.parent/"src"
    targets = ["./services/executive/execution"] + ["./"+str(p.relative_to(src))
                                                     for p in sorted(src.glob("services/*/*/guest"))]
    require(len(targets) == 22, "unexpected Go module set")
    for arch, target in ARCHES.items():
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


def standard_library(stage, vendor):
    """Authenticate each rust-src package and merge its locked dependency sources."""
    host = native_apk(DEFAULT/"packages", stage, stage, True)
    provenance = {}
    for arch in ARCHES:
        repo = TARGET/"selfhost-apk"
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


def rust(stage, out):
    src, vendor = out/"src", out/"vendor"
    run("cargo", "vendor", "--offline", "--locked", "--versioned-dirs", "--sync", NETWORK,
        vendor, cwd=src, stderr=subprocess.PIPE)
    packages = standard_library(stage, vendor)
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
    config = src/".cargo/config.toml"
    original = config.read_bytes()
    config.write_bytes(original+CARGO_CONFIG.encode())
    try:
        for manifest in ("Cargo.toml", NETWORK):
            run("cargo", "metadata", "--frozen", "--format-version=1", "--manifest-path", manifest, cwd=src)
    finally:
        config.write_bytes(original)
    return dict(crates=len(expected), rust_src=packages, omitted=sorted(removed))


def bare(src, repo, index):
    """Build a deterministic snapshot without reading or changing the user's Git index."""
    env = dict(PATH=os.environ["PATH"], LC_ALL="C", GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL="/dev/null",
               GIT_INDEX_FILE=str(index), GIT_AUTHOR_NAME="Glenda snapshot", GIT_AUTHOR_EMAIL="build@localhost",
               GIT_COMMITTER_NAME="Glenda snapshot", GIT_COMMITTER_EMAIL="build@localhost",
               GIT_AUTHOR_DATE="2000-01-01T00:00:00+0000", GIT_COMMITTER_DATE="2000-01-01T00:00:00+0000")

    def git(*args):
        return subprocess.check_output(["git", *args], cwd=src, env=env).decode().strip()

    git("init","--quiet","--template=","--bare","--initial-branch=main",repo)
    env.update(GIT_DIR=str(repo), GIT_WORK_TREE=str(src))
    git("add","--force","--all",".")
    tree = git("write-tree")
    commit = git("commit-tree",tree,"-m","Glenda self-hosting source snapshot")
    git("update-ref","refs/heads/main",commit)
    git("fsck","--strict")
    (repo/"git-daemon-export-ok").touch()
    (repo/"glenda-generated").write_text(commit+"\n")
    return dict(commit=commit, tree=tree)


def inventory(out):
    rows = []
    for entry in sorted(out.rglob("*")):
        name = entry.relative_to(out)
        require((name.parts[0] == "vendor" or "target" not in name.parts) and ".git" not in name.parts, "unexpected generated directory " + str(name))
        if entry.is_dir():
            continue
        if entry.is_symlink():
            require(entry.resolve().is_relative_to(out/"src"), "unexpected link")
        require(entry.suffix.lower() not in EXCLUDED and entry.is_file(), "forbidden artifact "+str(name))
        data = entry.read_bytes()
        if data.startswith(b"\x7fELF"):
            require(name.as_posix() in {"bootstrap/"+a+"/llgo" for a in ARCHES}, "unexpected executable")
        require(not data.startswith(b"!<arch>\n"), "non-source artifact")
        for kind in (b"", b"RSA ", b"EC ", b"OPENSSH ", b"ENCRYPTED "):
            require(b"-----BEGIN "+kind+b"PRIVATE KEY-----" not in data
                    or b"-----END "+kind+b"PRIVATE KEY-----" not in data, "key in source tree")
        row = dict(path=name.as_posix(), sha256=hashlib.sha256(data).hexdigest(), bytes=len(data),
                   mode=oct(entry.lstat().st_mode & 0o777))
        if entry.is_symlink():
            row["link"] = os.readlink(entry)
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
    parser.add_argument("--git-dir", type=Path, help="publish a separate generated bare glenda.git; omit src from payload")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(dir=TARGET) as tmp:
        stage = Path(tmp)
        out = stage/"payload"
        src = out/"src"
        original = project(src)
        meta = dict(format="glenda-selfhost-1", source=original)
        meta["llgo"] = llgo(stage, out/"bootstrap")
        meta["edk2"] = edk(out/"bootstrap/edk2")
        meta["rust"] = rust(stage, out)
        # Other developers may be editing the tree during cross compilation.
        # Refresh after the long step, while keeping the verified lock inputs.
        shutil.rmtree(src)
        fresh = project(src)
        require(all(fresh[name] == original[name] for name in original
                    if name.endswith(("Cargo.toml","Cargo.lock","go.mod","go.sum"))), "dependency inputs changed")
        require(all(sha(ROOT/name) == sha(src/name) == h for name,h in fresh.items()), "source changed")
        meta["source"] = original = fresh
        meta["files_sha256"] = inventory(out)
        if args.git_dir:
            repo = args.git_dir.parent.resolve()/args.git_dir.name
            require(repo.name == "glenda.git" and not repo.is_symlink() and ".git" not in repo.parts
                    and not repo.is_relative_to(OUTPUT) and not ROOT.is_relative_to(repo)
                    and (repo.is_relative_to(TARGET) or not repo.is_relative_to(ROOT)),
                    "expected a separate glenda.git outside the source tree")
            if repo.exists():
                marker = repo/"glenda-generated"
                require(marker.is_file() and not marker.is_symlink()
                        and marker.read_bytes() == (repo/"refs/heads/main").read_bytes()
                        and (repo/"HEAD").read_text().strip() == "ref: refs/heads/main",
                        "refusing to replace an unrelated Git repository")
            repo.parent.mkdir(parents=True, exist_ok=True)
            with tempfile.TemporaryDirectory(dir=repo.parent) as work:
                generated = Path(work)/"snapshot.git"
                meta["git"] = bare(src, generated, stage/"git-index")
                publish(generated, repo, "glenda-generated")
            shutil.rmtree(src)
        (out/"manifest.json").write_text(json.dumps(meta, indent=2, sort_keys=True)+"\n")
        (out/".glenda-generated").touch()
        publish(out, OUTPUT, ".glenda-generated")
        print(len(original), "sources,", meta["rust"]["crates"], "crates,",meta.get("git",{}))


if __name__ == "__main__":
    main()
