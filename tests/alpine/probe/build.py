#!/usr/bin/env python3
"""Cross-link an ordinary dynamic musl test program, without running it."""

import argparse
import json
from pathlib import Path
import subprocess
import sys
import tempfile

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
sys.path.insert(0, str(HERE.parents[2] / "tools/alpine"))
from prepare_base import HOST_SHA, LOCK, REPO, artifact, native_apk
from rootfs import DEFAULT, TARGETS, require, run, sha, sources

VERSION = "1.2.6-r7"
DEV = f"musl-dev-{VERSION}.apk"
DIGEST = {
    "loongarch64": "2db139e3d189df5d95fa5180657f6eb7031a91dd9edd7cc09e3f3ebd2b3f79cc",
    "x86_64": "4919412b97031273abfb67a863b51a93b3cdbd7e76e8740d73a9409660c4843d",
    "aarch64": "65ae46cabebe8c72e99a81ffcdff53529b4850877dc362e4571f4879e9693cd7",
    "riscv64": "f8bdaf55c5a6c8034d129af72e9575b7154ed8edc3981f60ea4f9606c9460ca7",
}


def sysroot(stage, dest, arch, cache, offline):
    evidence = stage / "evidence"
    evidence.mkdir()
    archive, manifest = sources(arch, stage / "source", dest / "source")
    apk = native_apk(cache, stage, evidence, offline)
    root = stage / "root"
    root.mkdir()
    loader = f"lib/ld-musl-{arch}.so.1"
    run("tar", "-xzf", archive, "-C", root, "./etc/apk/keys", "./" + loader,
        "./lib/apk/db/installed")
    installed = (root / "lib/apk/db/installed").read_text()
    require(f"\nP:musl\nV:{VERSION}\nA:{arch}\n" in installed, "unexpected Mini libc")
    repo = stage / "main" / arch
    repo.mkdir(parents=True)
    index = "APKINDEX.tar.gz"
    lock = {index: json.loads(LOCK.read_text())[arch][index], DEV: DIGEST[arch]}
    paths = [artifact(cache / arch, repo, name, REPO + arch + "/", digest, offline)
             for name, digest in lock.items()]
    policy = [*apk, "--root", root, "--arch", arch, "--no-network", "--no-cache",
              "--repositories-file", "/dev/null", "-X", repo.parent]
    log = run(*policy, "verify", *paths, stderr=subprocess.STDOUT)
    require(log.count(b": OK") == 2, "index or package verification incomplete")
    (evidence / "signatures.log").write_bytes(log)
    selected = stage / "selected"
    selected.mkdir()
    # Make apk select the locked version from the signed index itself.
    run(*policy, "fetch", "--output", selected, "musl-dev=" + VERSION)
    require(sha(selected / DEV) == DIGEST[arch], "index selection mismatch")
    run("bsdtar", "-xf", selected / DEV, "-C", root, "usr/include", "usr/lib")
    require(not (root / loader).is_symlink() and
            (root / "usr/lib/libc.so").resolve(strict=True) == root.resolve() / loader, "libc symlink")
    manifest.update(host_apk_sha256=HOST_SHA, packages=lock, loader_sha256=sha(root / loader))
    return root, evidence, manifest


def compile_probe(stage, root, arch, evidence, manifest):
    out = stage / "probe"
    lib = root / "usr/lib"
    interp = f"/lib/ld-musl-{arch}.so.1"
    source = HERE / "probe.c"
    run("clang", f"--target={arch}-linux-musl", f"--sysroot={root}", "-fuse-ld=lld",
        "-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-fPIE", "-pie",
        "-nostartfiles", "-nodefaultlibs", "-Wl,-z,now,-z,relro,-z,noexecstack",
        "-Wl,--dynamic-linker=" + interp, lib / "Scrt1.o", lib / "crti.o", source, HERE / "network.c",
        lib / "libc.so", lib / "crtn.o", "-o", out)
    audit = run("llvm-readelf", "-hld", out)
    require(b"DYN" in audit and interp.encode() in audit and audit.count(b"(NEEDED)") == 1
            and b"[libc.musl-" + arch.encode() + b".so.1]" in audit, "ELF linkage")
    (evidence / "elf.txt").write_bytes(audit)
    manifest.update(probe_sha256=sha(out), source_sha256={f: sha(HERE / f) for f in ("probe.c", "network.c", "probe.h")}, guest="untested")
    (evidence / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
    return out


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=TARGETS)
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--sysroot-only", action="store_true")
    parser.add_argument("--cache", type=Path, default=DEFAULT / "packages")
    args = parser.parse_args()
    dest = DEFAULT / args.arch
    with tempfile.TemporaryDirectory(dir=dest) as tmp:
        stage = Path(tmp)
        root, evidence, manifest = sysroot(stage, dest, args.arch, args.cache.absolute(), args.offline)
        if not args.sysroot_only:
            probe = compile_probe(stage, root, args.arch, evidence, manifest)
        for src, name in [(root, "probe-sysroot"), (evidence, "probe-evidence")]:
            prior = dest / name
            if prior.exists():
                prior.rename(stage / ("old-" + name))
            src.rename(prior)
        if not args.sysroot_only:
            probe.replace(dest / "probe")
            print(dest / "probe")


if __name__ == "__main__":
    main()
