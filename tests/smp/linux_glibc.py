"""Link to the exact glibc and loader already on each Debian disk."""
import json
from pathlib import Path
import re
import subprocess as sp
import tempfile

from run import check, digest

HERE = Path(__file__).resolve().parent
LOADERS = {
    "x86_64": "ld-linux-x86-64.so.2",
    "aarch64": "ld-linux-aarch64.so.1",
    "riscv64": "ld-linux-riscv64-lp64d.so.1",
    "loongarch64": "ld-linux-loongarch-lp64d.so.1",
}


def sources():
    return {name: digest(HERE/name) for name in ("linux_glibc.c", "linux_glibc.S", "../rseq/glibc-start.S")}


def build(arch, sysroot, disk, app):
    info = json.loads((disk.parent/"system/manifest.json").read_text())
    version = re.match(r"\d+\.\d+", info["packages"]["libc6"])[0]
    triplet = arch+"-linux-gnu"
    directory = "/usr/lib/"+triplet
    loader = LOADERS[arch]
    with tempfile.TemporaryDirectory() as tmp:
        td = Path(tmp)
        libs = {}
        for name in ("libc.so.6", loader):
            sp.run(["debugfs", "-R", f"dump {directory}/{name} {name}", disk.resolve()], cwd=td, check=True)
            libs[name] = digest(td/name)
        flags = ["-mno-outline-atomics"] if arch == "aarch64" else []
        sp.run(["clang", "--target="+triplet, "--sysroot="+str(sysroot.resolve()), "-fuse-ld=lld",
                "-O2", "-nostdlib", "-fPIE", "-pie", *flags, HERE/"linux_glibc.S", HERE/"linux_glibc.c",
                f"-Wl,--dynamic-linker={directory}/{loader},-rpath,{directory},-z,now", td/"libc.so.6", td/loader,
                "-o", app], check=True)
    audit = sp.check_output(["llvm-readelf", "-ld", "--dyn-syms", app], text=True)
    check(f"Requesting program interpreter: {directory}/{loader}]" in audit and "[libc.so.6]" in audit
          and "musl" not in audit and all(re.search(r"UND "+key+r"@GLIBC_", audit) for key in
              ("gnu_get_libc_version", "pthread_create", "pthread_join")), "expected Debian pthread imports")
    return dict(version=version, libs=libs, sources=sources())
