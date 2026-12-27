#!/usr/bin/env python3
"""Exercise both Go overlay profiles and the real generated GNA1 decoder on the host."""
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[2]
sys.dont_write_bytecode = True
sys.path.insert(0, str(ROOT / "tools/gonative"))
import build  # noqa: E402


def check(test, message):
    if not test:
        raise ValueError(message)


def render(go, arch, *options):
    with tempfile.TemporaryDirectory() as work:
        src = Path(work)
        data = json.loads(build.overlay(go, src, arch, *options).read_text())
        return {Path(v).relative_to(src).as_posix(): Path(v).read_text()
                for v in data["Replace"].values()}


def profiles(go, arch):
    single = render(go, arch)
    multi = render(go, arch, True)
    check(single == render(go, arch, False), "implicit profile differs from explicit single M")
    entry = f"runtime/rt0_linux_{arch}.s"
    check(single[entry] == (build.PORT / f"{arch}.s.in").read_text(), "changed single-M entry")
    check(single["runtime/netpoll_epoll.go"] == (build.PORT / "timers.go.in").read_text(),
          "changed single-M timers")
    check(single["runtime/glenda.go"].startswith((build.PORT / "port.go.in").read_text()),
          "changed single-M port")
    check(single["runtime/glenda_launch.go"] ==
          (build.PORT / "launch/record.go").read_text().replace("package launch", "package runtime"),
          "single-M launch depends on the new directory")
    check("const haveSysmon = false" in single["runtime/proc.go"] and
          "numCPUStartup=1;" in single["runtime/os_linux.go"] and
          "GLENDA_NCPU" not in single["runtime/glenda_launch.go"] and
          not any("glenda_smp" in path for path in single), "single-M profile lost isolation")
    check("__glenda_go_thread_start" in multi[entry] and
          "const haveSysmon = false" not in multi.get("runtime/proc.go", "") and
          "numCPUStartup=glendaNCPU;" in multi["runtime/os_linux.go"] and
          "func getCPUCount() int32 {return glendaNCPU}" in multi["runtime/os_linux.go"],
          "SMP scheduler or CPU propagation")
    return {path: multi["runtime/" + path] for path in
            ("glenda_cpu.go", "glenda_launch.go", "glenda_smp.go")}


def decode(go, sources):
    # Run the emitted startup routines as ordinary host Go, without loading
    # the target runtime or its assembly into the test process.
    with tempfile.TemporaryDirectory() as work:
        out = Path(work)
        for name in ("glenda_cpu.go", "glenda_launch.go"):
            (out / name).write_text(sources[name].replace("package runtime", "package launch"))
        session = re.search(r"^func glendaSession\(.*?^\}", sources["glenda_smp.go"], re.M | re.S)
        check(session, "missing session decoder")
        (out / "sessions.go").write_text("package launch\nvar glendaNCPU int32\n"
                                         "var glendaThreads,glendaProcess,glendaWait uintptr\n" +
                                         session[0] + "\n")
        for name in ("record_test.go", "cpu_test.go"):
            shutil.copyfile(build.PORT / "launch" / name, out / name)
        shutil.copyfile(Path(__file__).with_name("testdata") / "env_test.go", out / "env_test.go")
        env = dict(os.environ, CGO_ENABLED="0", GOTOOLCHAIN="local", GO111MODULE="off", GOWORK="off")
        for key in ("GOARCH", "GOOS"):
            env.pop(key, None)
        subprocess.run([go, "test", "-count=1", "."], cwd=out, env=env, check=True)


def main():
    go = os.environ.get("GO", "go")
    reference = None
    for arch in build.ARCH.values():
        sources = profiles(go, arch)
        check(reference is None or sources == reference, "architecture-dependent startup decoder")
        reference = sources
        print(arch, "single-M and SMP overlays OK", flush=True)
    decode(go, reference)


if __name__ == "__main__":
    main()
