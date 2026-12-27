#!/usr/bin/env python3
"""Compare exit costs for two native media differing only in UnixFiles."""
import argparse
import json
from pathlib import Path
import re
import statistics
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from smp import (PLATFORMS, check, devices, firmware, firmware_paths, inspect,  # noqa: E402
                 kernel_args, qemu_command, sha)

FIELDS = ("threads", "files", "process", "receipts", "endpoints")
VARIANTS = ("before", "after")


def identity(folder):
    index = json.loads((folder / "boot.index").read_text())
    kernel = sha(folder / "kernel.fatelf")
    root = sha(folder / "root.cpio")
    check(index["product"]["personality"] == "native" and not index["product"]["dev_slice"]
          and index["product"]["rootfs"] == root and index["kernel"] == "kernel.fatelf"
          and index["sha256"] == kernel, "unexpected Native product")
    modules = index["modules"]
    check(len(modules) == len(set(m["name"] for m in modules)), "duplicate service")
    for m in modules:
        check(re.fullmatch(r"m[0-9]{7}\.fat", m["file"]) and sha(folder / m["file"]) == m["sha256"],
              "inconsistent module")
    loader = {p.name: sha(p) for p in sorted(folder.glob("BOOT*.EFI"))}
    files = next(m for m in modules if m["name"] == "unix-files")
    digest = files.pop("sha256")
    del index["approval"]
    check(len(loader) == len(PLATFORMS), "missing loader")
    return dict(loader=loader, content=index), dict(service=digest, image=sha(folder / "glenda.img"))


def inputs(args):
    left, before = identity(args.before)
    right, after = identity(args.after)
    check(left == right and all(before[k] != after[k] for k in before), "non-isolated comparison")
    return dict(rounds=args.rounds, common=left, before=before, after=after,
                source=sha(Path(__file__).with_name("main.go")),
                firmware={a: [sha(p) for p in firmware_paths(a)] for a in PLATFORMS},
                qemu={a: sp.check_output(qemu_command(a)+["--version"], text=True).splitlines()[0]
                      for a in PLATFORMS})


def schedule(meta):
    check(meta["source"] == sha(Path(__file__).with_name("main.go")), "probe changed")
    check(type(meta["rounds"]) is int and 1 <= meta["rounds"] <= 20, "invalid trial count")
    for r in range(meta["rounds"]):
        for i, arch in enumerate(PLATFORMS):
            for side in (VARIANTS if (i+r) % 2 == 0 else VARIANTS[::-1]):
                yield arch, side, f"{arch}-{r}-{side}.log"


def replay(folder):
    meta = json.loads((folder / "inputs.json").read_text())
    observations = []
    median = {}
    for arch, side, name in schedule(meta):
        path = folder / name
        raw = path.read_text(errors="replace")
        data = inspect(raw, arch, 4, "gate")
        rows = [line for line in raw.splitlines() if line.startswith("GLENDA:NATIVE_REAP ")]
        check(len(rows) == 1, "missing or duplicate exit sample")
        values = re.fullmatch("GLENDA:NATIVE_REAP pid=1 " + " ".join(k+r"=(\d+)" for k in FIELDS), rows[0])
        check(values and raw.index("GO_SMP ") < raw.index(rows[0]) < raw.index("GLENDA:PROCESS exit "),
              "exit timing order")
        ticks = dict(zip(FIELDS, map(int, values.groups())))
        hz = data["frequency"]
        check(all(0 < t <= 10 * hz for t in ticks.values()), "incomplete exit intervals")
        observations.append(dict(arch=arch, variant=side, name=name, sha256=sha(path), hz=hz, ticks=ticks,
                                 files_ns=ticks["files"] * 1_000_000_000 // hz))
    check(len(observations) == len(list(folder.glob("*.log"))), "extra logs")
    for a in PLATFORMS:
        median[a] = {v: statistics.median(s["files_ns"] for s in observations
                                          if s["arch"] == a and s["variant"] == v) for v in VARIANTS}
    return json.dumps(dict(inputs=meta, observations=observations, median_files_ns=median), indent=2)+"\n"


def main():
    p = argparse.ArgumentParser(description=__doc__)
    g = p.add_mutually_exclusive_group(required=True)
    g.add_argument("--report", type=Path)
    g.add_argument("--replay", type=Path)
    p.add_argument("--before", type=Path)
    p.add_argument("--after", type=Path)
    p.add_argument("--min-memory-gib", type=int, default=4)
    p.add_argument("--rounds", type=int, default=3)
    args = p.parse_args()
    if args.replay:
        data = replay(args.replay)
        check(data == (args.replay / "summary.json").read_text(), "changed exit evidence")
        print(data, end="")
        return
    if not args.before or not args.after:
        p.error("--report needs --before and --after image directories")
    out = args.report
    meta = inputs(args)
    out.mkdir(parents=True)
    (out / "inputs.json").write_text(json.dumps(meta, indent=2)+"\n")
    with tempfile.TemporaryDirectory() as tmp:
        for arch, side, name in schedule(meta):
            while int(re.search(r"MemAvailable:\s+(\d+)", Path("/proc/meminfo").read_text())[1]) <= (
                    args.min_memory_gib << 20):
                time.sleep(3)
            image = getattr(args, side) / "glenda.img"
            cmd = firmware(arch, image.resolve(), Path(tmp), 4) + devices(arch, None)
            cmd += kernel_args("glenda.native.overlap=on glenda.native.clock=gate")
            with (out / name).open("xb") as f:
                sp.run(cmd, stdin=sp.DEVNULL, stdout=f, stderr=sp.STDOUT, check=True, timeout=120)
            print(name, flush=True)
    check(inputs(args) == meta, "media changed during capture")
    (out / "summary.json").write_text(replay(out))


if __name__ == "__main__":
    main()
