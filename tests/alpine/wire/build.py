#!/usr/bin/env python3
"""Cross-compile the route and timeout probe with authenticated Alpine musl."""
import argparse
import json
from pathlib import Path
import runpy
import tempfile

HERE = Path(__file__).resolve().parent
probe = runpy.run_path(str(HERE.parent / "probe/build.py"))
run, sha, require = (probe[key] for key in ("run", "sha", "require"))


def build(arch, offline=False):
    dest = probe["DEFAULT"] / arch
    cache = dest.parent / "packages"
    with tempfile.TemporaryDirectory(dir=dest) as temp:
        stage = Path(temp)
        root, evidence, manifest = probe["sysroot"](stage, dest, arch, cache, offline)
        lib = root / "usr/lib"
        source = HERE / "path.c"
        interp = f"/lib/ld-musl-{arch}.so.1"
        out = stage / "wire"
        run("clang", f"--target={arch}-linux-musl", f"--sysroot={root}", "-fuse-ld=lld",
            "-std=c11", "-O2", "-Wall", "-Wextra", "-Werror", "-fPIE", "-pie",
            "-nostartfiles", "-nodefaultlibs", "-Wl,-z,now,-z,relro,-z,noexecstack,-z,separate-code,-z,max-page-size=4096",
            "-Wl,--dynamic-linker=" + interp, lib / "Scrt1.o", lib / "crti.o", source,
            lib / "libc.so", lib / "crtn.o", "-o", out)
        audit = run("llvm-readelf", "-hld", out)
        require(b"DYN" in audit and interp.encode() in audit and audit.count(b"(NEEDED)") == 1
                and b"[libc.musl-" + arch.encode() + b".so.1]" in audit, "probe ELF linkage")
        manifest.update(binary_sha256=sha(out), source_sha256=sha(source), guest="untested")
        (evidence / "elf.txt").write_bytes(audit)
        (evidence / "manifest.json").write_text(json.dumps(manifest, indent=2) + "\n")
        prior = dest / "wire-evidence"
        if prior.exists():
            prior.rename(stage / "old")
        evidence.rename(prior)
        out.replace(dest / "wire")
        return dest / "wire"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=probe["TARGETS"])
    parser.add_argument("--offline", action="store_true")
    args = parser.parse_args()
    print(build(args.arch, args.offline))
