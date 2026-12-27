#!/usr/bin/env python3
"""Check the opt-in m.park overlay and exercise its emitted code on the host."""
import argparse
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

from overlay import build, check, render


def rejected(call):
    try:
        call()
    except ValueError:
        return
    raise ValueError("unexpected park overlay accepted")


def profiles(go, arch):
    single = render(go, arch)
    multi = render(go, arch, True)
    check(single == render(go, arch, False, "standard"), "single M changed")
    check(multi == render(go, arch, True, "standard"), "default SMP changed")
    rejected(lambda: render(go, arch, False, "registered"))
    rejected(lambda: render(go, arch, True, "unknown"))
    opt = render(go, arch, True, "registered")
    diff = {k for k in multi.keys() | opt.keys() if opt.get(k) != multi.get(k)}
    check(diff == {"runtime/" + f for f in ("proc.go", "rwmutex.go", "glenda_park.go")},
          "unexpected runtime overlay change")
    for name, sleeps, wakes in (("proc.go", 1, 4), ("rwmutex.go", 2, 2)):
        text = opt["runtime/" + name]
        check(text.count("glendaParkSleep(") == sleeps and text.count("glendaParkWake(") == wakes,
              "incomplete park overlay")
        check(text.count("noteclear(&m.park)") == 2 if name == "rwmutex.go" else
              "noteclear(&gp.m.park)" in text, "missing clear")
    rw = opt["runtime/rwmutex.go"]
    check("glendaParkWake(&reader.park)" in rw and "glendaParkWake(&w.park)" in rw,
          "incomplete reader or writer wake")
    return opt["runtime/glenda_park.go"]


def unknown_site(go):
    src = Path(subprocess.check_output([go, "env", "GOROOT"], text=True).strip()) / "src/runtime"
    with tempfile.TemporaryDirectory() as tmp:
        rt = Path(tmp)
        proc = (src / "proc.go").read_text()
        shutil.copyfile(src / "rwmutex.go", rt / "rwmutex.go")
        def install(text):
            build.registered_park(rt, text, lambda *args: None)
        install(proc)
        rejected(lambda: install(proc + "\nnotesleep(&m.park)\n"))
        (rt / "extra.go").write_text("package runtime\nfunc f(m *m){ notewakeup(&m.park) }\n")
        rejected(lambda: install(proc))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--race", action="store_true")
    args = p.parse_args()
    go = os.environ.get("GO", "go")
    sources = {profiles(go, arch) for arch in build.ARCH.values()}
    check(len(sources) == 1, "architecture-dependent park code")
    unknown_site(go)
    with tempfile.TemporaryDirectory() as tmp:
        out = Path(tmp)
        source = sources.pop().replace("package runtime", "package park")
        source = source.replace('import "internal/runtime/atomic"', "")
        (out / "emitted_test.go").write_text(source)
        shutil.copyfile(Path(__file__).with_name("testdata") / "park_test.go.in", out / "park_test.go")
        env = dict(os.environ, GO111MODULE="off", GOWORK="off", GOTOOLCHAIN="local",
                   CGO_ENABLED=str(int(args.race)))
        for k in ("GOARCH", "GOOS"):
            env.pop(k, None)
        subprocess.run([go, "test", "-count=1", "-timeout=45s", *(["-race"] if args.race else []), "."],
                       cwd=out, env=env, check=True)


if __name__ == "__main__":
    main()
