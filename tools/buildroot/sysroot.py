#!/usr/bin/env python3
"""Check installed musl headers and extract Glenda's target-side C layout."""
from hashlib import sha256
import json
from pathlib import Path
import re
import struct
import subprocess
import sys
import tempfile

from manifest import ARCH, ROOT, check, digest

MUSL = "d585fd3b613c66151fc3249e8ed44f77020cb5e6c1e635a616d3f9f82460512a"
HEADERS = """errno.h fcntl.h poll.h pthread.h signal.h sys/epoll.h sys/socket.h
sys/stat.h sys/time.h sys/uio.h termios.h time.h unistd.h""".split()
TYPES = {
    "long": "", "void *": "", "time_t": "", "off_t": "", "pthread_t": "",
    "pthread_mutex_t": "", "pthread_cond_t": "", "pthread_barrier_t": "",
    "pthread_rwlock_t": "", "pthread_attr_t": "", "sigset_t": "", "siginfo_t": "",
    "struct sigaction": "sa_handler sa_mask sa_flags",
    "struct stat": "st_dev st_ino st_mode st_nlink st_uid st_gid st_rdev st_size st_blksize st_blocks st_atim st_mtim st_ctim",
    "struct timespec": "tv_sec tv_nsec", "struct timeval": "tv_sec tv_usec",
    "struct pollfd": "fd events revents", "struct epoll_event": "events data",
    "struct iovec": "iov_base iov_len",
    "struct msghdr": "msg_name msg_namelen msg_iov msg_iovlen msg_control msg_controllen msg_flags",
    "struct termios": "c_iflag c_oflag c_cflag c_lflag c_cc",
}


def fields():
    for name, names in TYPES.items():
        yield name + ".size", f"sizeof({name})"
        yield name + ".align", f"_Alignof({name})"
        for key in names.split():
            yield name + "." + key, f"__builtin_offsetof({name}, {key})"


def headers(root):
    return {str(path.relative_to(root)): digest(path) for path in root.rglob("*") if path.is_file()}


def target(work, archive, sdk, arch, errors):
    work.mkdir()
    subprocess.run(["tar", "-xzf", archive, "--strip-components=1", "-C", work], check=True)
    subprocess.run(["make", "-j4", "-s", "-C", work, f"ARCH={arch}", "prefix=/usr",
                    f"DESTDIR={work}/ref", "install-headers"], stdout=subprocess.DEVNULL, check=True)
    baseline = headers(work/"ref/usr/include")
    extra = headers(ROOT/"runtime/native/include")
    check(not baseline.keys() & extra.keys(), sdk, "shadowed public header")
    include = sdk/"sysroot/usr/include"
    expected = baseline | extra
    installed = headers(include)
    diff = [p for p in expected.keys() | installed.keys() if expected.get(p) != installed.get(p)]
    check(not diff, sdk, f"unexpected headers {sorted(diff)}")
    source = "#define _GNU_SOURCE\n" + "".join(f"#include <{h}>\n" for h in HEADERS)
    for key, n in errors.items():
        source += f'_Static_assert({key} == {n}, "{key}");\n'
    source += '__attribute__((section(".glenda"))) const unsigned data[] = {\n'
    source += ",\n".join(value for _, value in fields()) + "};\n"
    obj = work/"layout.o"
    flags = ["--target="+arch+"-unknown-glenda"]
    if arch == "riscv64":
        flags.extend(["-march=rv64gc", "-mabi=lp64d"])
    check("CC=clang "+" ".join(flags) in (sdk/"musl/config.mak").read_text().splitlines(), sdk,
          "unexpected musl target flags")
    subprocess.run(["clang", *flags, "-ffreestanding", "-nostdinc",
                    "-isystem", include, "-std=c11", "-x", "c", "-c", "-", "-o", obj],
                   check=True, text=True, input=source)
    blob = work/"layout.bin"
    subprocess.run(["llvm-objcopy", "--dump-section", ".glenda="+str(blob), obj], check=True)
    raw = blob.read_bytes()
    layout = dict(zip((name for name, _ in fields()), struct.unpack("<"+"I"*len(list(fields())), raw), strict=True))
    # Native guest file and readiness adapters use these LP64 views. Wire
    # records remain packed in the protocol's own representation.
    x86 = arch == "x86_64"
    checks = {
        "struct epoll_event": [12, 1, 0, 4] if x86 else [16, 8, 0, 8],
        "struct pollfd": [8, 4, 0, 4, 6],
        "struct timespec": [16, 8, 0, 8],
        "struct iovec": [16, 8, 0, 8],
        "struct stat": ([144, 8, 0, 8, 24, 16, 28, 32, 40] if x86 else
                        [128, 8, 0, 8, 16, 20, 24, 28, 32]) + [48, 56, 64, 72, 88, 104],
    }
    for name, values in checks.items():
        actual = [value for key, value in layout.items() if key.startswith(name+".")]
        check(actual == values, sdk, f"incompatible {name}: {actual}")
    return dict(machine=ARCH[arch], layout=layout, headers=len(installed),
                header_digest=sha256(json.dumps(installed, sort_keys=True).encode()).hexdigest())


def main(output):
    archive = output.parent/"dl/glenda-musl/musl-1.2.6.tar.gz"
    check(digest(archive) == MUSL, archive, "musl release hash")
    idl = ROOT/"interfaces/unix/errno.idl"
    errors = dict(re.findall(r"^\s*(E[A-Z0-9_]+)\s*=\s*(\d+)", idl.read_text(), re.M))
    check(len(errors) == len(set(errors.values())) == 131, idl, "unexpected UnixError table")
    with tempfile.TemporaryDirectory() as tmp:
        views = {a: target(Path(tmp)/a, archive, output/"glenda"/("fat-"+a), a, errors) for a in ARCH}
    report = dict(musl=MUSL, errors=digest(idl), names=len(errors), targets=views)
    (output/"images/glenda-views.json").write_text(json.dumps(report, indent=2, sort_keys=True)+"\n")


if __name__ == "__main__":
    main(Path(sys.argv[1]).resolve())
