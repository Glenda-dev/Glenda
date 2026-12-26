"""Validate the native dependency closure and capture build inputs before packaging."""
from collections import Counter
from hashlib import sha256
from pathlib import Path
import json
import os
import re
import struct
import subprocess
import sys

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
ARCH = {"aarch64": 183, "riscv64": 243, "x86_64": 62, "loongarch64": 258}
LOADER = "lib/ld-glenda.so.1"


def command(*args):
    return subprocess.check_output(args, text=True, env={**os.environ, "LC_ALL": "C"})


def digest(path):
    return sha256(path.read_bytes()).hexdigest()


def tree(path):
    files = {}
    for f in sorted(path.rglob("*")):
        if f.is_file() and "__pycache__" not in f.parts:
            files[str(f.relative_to(path))] = digest(f)
    return sha256(json.dumps(files, sort_keys=True).encode()).hexdigest()


def check(ok, path, why):
    if not ok:
        raise ValueError(f"{path} {why}")


def symbols(path, defined):
    output = command("llvm-nm", "-D", "--format=posix",
                     "--defined-only" if defined else "--undefined-only", path)
    return {line.split()[0] for line in output.splitlines()
            if line and (defined or line.split()[1] == "U")}


def check_gates(path, sdk, raw, traps):
    # Both entry points are position-independent assembly without relocations.
    # Match complete code, including the selector load and the return PC.
    ph = struct.unpack_from("<Q", raw, 32)[0]
    step, count = struct.unpack_from("<HH", raw, 54)
    text = []
    for i in range(count):
        kind, flags, off, va, _, size = struct.unpack_from("<IIQQQQ", raw, ph + i*step)
        if kind == 1 and flags == 5:
            text.append((va, raw[off:off+size]))
    expected = []
    for name, section in [("invoke", ".text"), ("safepoint", ".safepoint")]:
        obj = sdk / (name+".o")
        gate = subprocess.check_output(["llvm-objcopy", "-O", "binary", "--only-section="+section, obj, "-"])
        sites = [(va+code.index(gate)) for va,code in text if gate in code]
        check(gate and sum(code.count(gate) for _,code in text)==1, path, f"invalid {name} entry")
        listing = command("llvm-objdump", "-d", "--no-show-raw-insn", obj)
        [(position, opcode)] = re.findall(r"^\s*([0-9a-f]+):\s+(svc|ecall|syscall)\b", listing, re.M)
        expected.append((sites[0]+int(position,16), opcode))
        if name == "safepoint":
            dyn = command("llvm-nm", "-D", "--defined-only", "--format=posix", path)
            pc, = re.findall(r"^__glenda_resume T ([0-9a-f]+) ", dyn, re.M)
            check(int(pc,16)==sites[0]+32, path, "unexpected 0407 resume PC")
    check(sorted((int(pc,16),op) for pc,op in traps)==sorted(expected), path, "unmatched Invoke")


def elf(path, isa, kind, exports, sdk):
    raw = path.read_bytes()
    check(raw[:7] == b"\x7fELF\x02\x01\x01", path, "invalid ELF")
    typ, machine, _, entry = struct.unpack_from("<HHIQ", raw, 16)
    check((typ, machine) == (3, ARCH[isa]), path, "unexpected ELF type or machine")
    h = command("llvm-readelf", "-lW", path)
    d = command("llvm-readelf", "-dW", path)
    needed = re.findall(r"\(NEEDED\).*?\[(.*?)\]", d)
    interp = re.findall(r"Requesting program interpreter: (.*?)\]", h)
    expected = kind == "app"
    check(needed == (["libc.so"] if expected else []), path, f"dependencies {needed}")
    check(interp == (["/" + LOADER] if expected else []), path, f"interpreter {interp}")
    check("GNU_STACK" in h and "GNU_RELRO" in h and "RWE" not in h, path, "permissions")
    check("TEXTREL" not in d and "RPATH" not in d and "RUNPATH" not in d, path, "dynamic path")
    check(entry or kind == "probe", path, "missing entry")
    imports = symbols(path, False)
    check(not imports - exports, path, f"unresolved {sorted(imports-exports)}")
    check(not ({"glenda_entry", "glenda_driver"} & symbols(path, True)), path, "module entry")
    code = command("llvm-objdump", "-d", "--no-show-raw-insn", path)
    traps = re.findall(r"^\s*([0-9a-f]+):\s+(svc|ecall|syscall)\b", code, re.M)
    if kind == "ldso":
        check_gates(path, sdk, raw, traps)
    else:
        check(not traps, path, f"unexpected traps {traps}")
    rel = command("llvm-readelf", "-rW", path)
    return dict(sha256=digest(path), entry=entry, machine=machine, interpreter=interp,
                needed=needed, imports=sorted(imports), traps=traps,
                tls=[line.strip() for line in h.splitlines() if line.strip().startswith("TLS ")],
                relocations=dict(Counter(re.findall(r"\bR_[A-Z0-9_]+", rel))))


def target(output, isa):
    sdk = output/"glenda"/("fat-"+isa)
    stage = output/"images/glenda"/isa
    lib = stage/LOADER
    exports = symbols(lib, True)
    for name in ["malloc", "pthread_join", "pthread_create", "pthread_cancel",
                 "glenda_fork_register", "__glenda_thread_start", "__glenda_signal_start",
                 "dlopen", "eventfd", "epoll_wait", "sendfile", "cpowl"]:
        check(name in exports, lib, "missing " + name)
    config = sdk/"nginx/objs/ngx_auto_config.h"
    defines = config.read_text() + (sdk/"nginx/objs/ngx_auto_headers.h").read_text()
    for macro in ["GLENDA", "THREADS", "HAVE_EPOLL", "HAVE_EVENTFD", "HAVE_SENDFILE"]:
        check(re.search(r"^#define NGX_" + macro + r"\s+1$", defines, re.M), config, macro)
    check("#define NGX_LINUX " not in defines, config, "Linux ABI")
    files = {LOADER: "ldso", "lib/libprobe.so": "probe", "init": "app",
             "usr/sbin/nginx": "app", "bin/busybox": "app", "bin/sh": "app"}
    images = {name: elf(stage/name, isa, kind, exports, sdk) for name, kind in files.items()}
    return dict(target=isa+"-unknown-glenda", sysroot=tree(sdk/"sysroot"), files=images,
                config=digest(config), applets=digest(sdk/"busybox/.config"),
                configure=next(s for s in defines.splitlines() if s.startswith("#define NGX_CONFIGURE ")),
                compile_flags=(sdk/"musl/config.mak").read_text().splitlines())


def main(output):
    stage = output/"images/glenda"
    data = {str(p.relative_to(stage)): digest(p) for p in stage.rglob("*")
            if p.is_file() and p.relative_to(stage).parts[0] not in ARCH}
    sources = {f.name: digest(f) for f in (output.parent/"dl").glob("*/*.tar.*")}
    tools = {t: command(t, "--version").splitlines()[0] for t in
             ["clang", "ld.lld", "llvm-strip", "rustc", "make", "python3"]}
    inputs = {s: tree(ROOT/s) for s in ("runtime/native", "tools/native", "tools/buildroot",
                                       "interfaces/unix", "interfaces/runtime", "interfaces/event")}
    archive = output/"images/glenda.cpio"
    report = dict(buildroot="2026.11", sources=sources, tools=tools, inputs=inputs,
                  data=data, targets={isa: target(output, isa) for isa in ARCH},
                  rootfs=digest(archive) if archive.exists() else None)
    (output/"images/glenda-build.json").write_text(json.dumps(report, indent=2, sort_keys=True)+"\n")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
