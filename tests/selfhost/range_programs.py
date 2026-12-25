#!/usr/bin/env python3
"""Build small real file-copy clients from the authenticated Alpine toolchain and host Go."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess as sp
import sys
import tempfile

sys.dont_write_bytecode = True
HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(ROOT/"tools/selfhost"))
from packages import DEFAULT, native_apk, verify, sources, sha, require

TARGETS = {"x86_64":"amd64", "aarch64":"arm64", "riscv64":"riscv64"}
HOST = ("llvm23-libs libffi libstdc++ libxml2 musl zlib zstd-libs libncursesw "
        "scudo-malloc xz-libs").split()


def toolchain(mirror, work, root, apk, arch):
    stage = work/arch
    stage.mkdir()
    archive, _ = sources(arch, stage/"source", DEFAULT/arch/"source")
    trust = stage/"trust"
    trust.mkdir()
    sp.run(["tar","-xzf",archive,"-C",trust,"./etc/apk/keys"], check=True)
    manifest = json.loads((mirror/arch/"manifest.json").read_bytes())
    require(manifest["arch"] == arch and manifest["mini_sha256"] == sha(archive), "wrong mirror")
    names = ["rust","libgcc","libgcc-static"] + (HOST if arch=="x86_64" else [])
    inputs = {}
    for name in names:
        row = manifest["packages"][name]
        if name == "rust":
            require(row["version"] == "1.100.1-r0", "unexpected rustc")
        if name.startswith("libgcc"):
            require(row["version"] == "15.2.0-r9", "unexpected libgcc")
        src = mirror/row["path"]
        require(src.parent == mirror/"main"/arch and not src.is_symlink()
                and src.name == name+"-"+row["version"]+".apk", "wrong package path")
        inputs[name] = stage/src.name
        shutil.copyfile(src, inputs[name])
        require(sha(inputs[name]) == row["sha256"], "wrong package digest")
    verify([*apk,"--root",trust,"--arch",arch,"--no-network","--no-cache",
            "--repositories-file","/dev/null"], list(inputs.values()))
    for name, src in inputs.items():
        dest = root/arch if name.startswith("libgcc") else root
        dest.mkdir(exist_ok=True)
        subset = ["usr/lib/rustlib"] if name=="rust" and arch!="x86_64" else []
        sp.run(["tar","--ignore-zeros","--warning=no-unknown-keyword","-xzf",src,"-C",dest,"--no-same-owner",
                "--no-same-permissions",*subset], check=True)
    lib = root/arch/"usr/lib"
    (lib/"libgcc_s.so").symlink_to("libgcc_s.so.1")
    (lib/"libgcc.a").symlink_to(f"gcc/{arch}-alpine-linux-musl/15.2.0/libgcc.a")
    return {p.name:sha(p) for p in inputs.values()}


def rust(root, work, arch):
    # Run Alpine's own compiler and standard libraries under musl. Only
    # the output directory and an isolated /tmp are writable in the sandbox.
    sp.run(["bwrap","--unshare-all","--die-with-parent","--clearenv","--ro-bind","/usr","/usr",
            "--symlink","usr/lib","/lib","--symlink","usr/lib","/lib64","--proc","/proc",
            "--dev","/dev","--tmpfs","/tmp","--setenv","PATH","/usr/bin","--ro-bind",root,"/rust",
            "--ro-bind",DEFAULT/arch/"probe-sysroot","/sysroot","--bind",work,"/work","--chdir","/work",
            "--","/rust/lib/ld-musl-x86_64.so.1","--library-path","/rust/lib:/rust/usr/lib:/rust/x86_64/usr/lib",
            "/rust/usr/bin/rustc","--sysroot","/rust/usr","--target",arch+"-alpine-linux-musl",
            "-Cpanic=abort","-Copt-level=2","-Cstrip=symbols","-Ctarget-feature=-crt-static",
            "-Clinker=clang","-Clink-arg=--target="+arch+"-linux-musl","-Clink-arg=--sysroot=/sysroot",
            "-Clink-arg=-fuse-ld=lld","-Clink-arg=-nostartfiles","-Clink-arg=/sysroot/usr/lib/Scrt1.o",
            "-L",f"/rust/{arch}/usr/lib","range.rs","-o",f"rust-{arch}"], check=True)


def build(mirror, output, splice=False):
    output.mkdir(mode=0o700, parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory() as td:
        temp = Path(td)
        host = native_apk(DEFAULT/"packages", temp, temp, True)
        root = temp/"rust"
        root.mkdir()
        stage = temp/"stage"
        stage.mkdir()
        shutil.copyfile(HERE/("splice.rs" if splice else "range.rs"), stage/"range.rs")
        report = {}
        for arch in TARGETS:
            report[arch] = toolchain(mirror, temp, root, host, arch)
            rust(root, stage, arch)
            shutil.copyfile(stage/f"rust-{arch}", output/f"rust-{arch}")
            shutil.copyfile(root/arch/"usr/lib/libgcc_s.so.1", output/f"gcc-{arch}.so")
    if splice:
        (output/"versions.json").write_text(json.dumps(report, indent=2)+"\n")
        return
    env = dict(os.environ, GOTOOLCHAIN="local", GOPROXY="off", GOSUMDB="off",
               CGO_ENABLED="0", GOOS="linux", GOMAXPROCS="3")
    report["go"] = sp.check_output(["go","version"], env=env, text=True).strip()
    with tempfile.TemporaryDirectory() as td:
        for arch, target in TARGETS.items():
            sp.run(["go","build","-buildvcs=false","-trimpath","-ldflags=-s -w",
                    "-o",output/f"go-{arch}",HERE/"rangego/main.go"], cwd=td,
                   env=dict(env, GOARCH=target, GOCACHE=td), check=True)
    (output/"versions.json").write_text(json.dumps(report, indent=2)+"\n")


if __name__=="__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--mirror", type=Path, default=ROOT/"target/selfhost-apk")
    parser.add_argument("--splice", action="store_true")
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    build(args.mirror.resolve(), args.output.resolve(), args.splice)
