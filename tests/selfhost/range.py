#!/usr/bin/env python3
"""Run or replay the real Alpine Rust and Go file-copy workloads."""
import argparse
import json
from pathlib import Path
import re
from statistics import median
import subprocess as sp
import tempfile

from vm import build
from console import Guest, TARGET, TRACE, command_interval, copy_layer, digest, require

ARCHES = {"aarch64": "arm64", "riscv64": "riscv64", "x86_64": "amd64"}


def commands(legacy, trace):
    tail = " trace" if trace else ""
    return [("LD_LIBRARY_PATH=/ /rust"+tail, "RUST_RANGE_PASS"),
            ("GOMAXPROCS=1 /gocopy"+tail, "GO_RANGE_PASS"),
            ("/probe "+("legacy" if legacy else "new"), "COPY_RANGE_PASS")]


def payload(arch, programs):
    return {"rust": programs/f"rust-{arch}", "gocopy": programs/f"go-{arch}",
            "libgcc_s.so.1": programs/f"gcc-{arch}.so"}


def run(arch, image, programs, output, legacy, trace, *, source="range.c",
        clients=payload, script=commands):
    output.mkdir(mode=0o700, parents=True, exist_ok=False)
    build(arch, source, output/"probe")
    with tempfile.TemporaryDirectory(dir=output) as tmp:
        work = Path(tmp)
        disk = work/"root.ext4"
        copy_layer(TARGET/"alpine"/arch/"system.ext4", disk)
        setup = []
        sources = clients(arch, programs) | {"probe": output/"probe"}
        if trace:
            (work/"all").write_bytes(b"all\n")
            sources["etc/glenda.trace"] = work/"all"
        inputs = {}
        for n, (dest, src) in enumerate(sources.items()):
            host = work/f"input{n}"
            host.write_bytes(src.read_bytes())
            inputs[dest] = digest(host)
            mode = "0100644" if dest in ("etc/glenda.trace", "libgcc_s.so.1") else "0100755"
            setup.extend([f"write {host.name} /{dest}", f"set_inode_field /{dest} mode {mode}",
                          f"set_inode_field /{dest} uid 0", f"set_inode_field /{dest} gid 0"])
        sp.run(["debugfs", "-w", "-f", "-", disk], cwd=work, stdout=sp.DEVNULL,
               input=("\n".join(setup)+"\n").encode(), check=True)
        for dest in inputs:
            data = sp.check_output(["debugfs","-R","cat /"+dest,disk], stderr=sp.DEVNULL)
            require(data == sources[dest].read_bytes(), "guest program changed")
        with Guest(arch, output/"run", disk, image) as guest:
            for cmd, marker in script(legacy, trace):
                guest.expect("/ # ", 180)
                status, text = guest.command(cmd, timeout=300, status=None)
                require(status == 0 and marker in text.splitlines(), text[-400:])
            guest.expect("/ # ", 90)
            guest.send("exit 0")
            guest.finish(90)
        with (output/"fsck.log").open("wb") as log:
            sp.run(["e2fsck", "-fn", disk], check=True, stdout=log, stderr=sp.STDOUT)
        (output/"checks.json").write_text(json.dumps(dict(inputs=inputs, layer=digest(disk),
              fsck=digest(output/"fsck.log"), returncode=0), indent=2)+"\n")


def call_evidence(raw, arch, legacy, trace, go):
    cfr, send, read, write = (326, 40, 0, 1) if arch == "x86_64" else (285, 71, 63, 64)
    calls = [(int(m[2]), int(m[5], 16)) for m in TRACE.finditer(raw)]
    copied = [v for k, v in calls if k == cfr]
    fallback = [v for k, v in calls if k == send]
    buffered = [calls.count((op, 32768)) for op in (read, write)]
    # Even with full tracing off the old persona emits a record per ENOSYS.
    failures = (242 if go and not trace else 2) if legacy else 0
    success = [4096, 0, 262144, 0] if go else [4096, 0, 4096, 0, 262144, 0, 262144, 0]
    expect = success if trace and not legacy else [2**64-38] * failures
    require(copied == expect and fallback == (success if legacy and trace and not go else [])
            and buffered == ([8, 8] if go and legacy and trace else [0, 0]), "wrong copy path")
    return dict(enosys=failures, copied=copied if not legacy else [], sendfile=fallback,
                reads_writes_32k=buffered)


def verify_boot(arch, image, programs, output, trace, source, clients):
    path = output/"run"
    launch, result, sent = [json.loads((path/f).read_bytes()) for f in
                            ("launch.json", "result.json", "input.json")]
    check = json.loads((output/"checks.json").read_bytes())
    cmd = launch["command"]
    require(launch["arch"] == arch and launch["image"] == digest(image/"glenda.img")
            and launch["manifest"] == digest(image/"boot.index")
            and cmd.count("-smp") == 1 and cmd[cmd.index("-smp")+1] == "1"
            and cmd.count("-m") == 1 and cmd[cmd.index("-m")+1] == "2048", "wrong image or VM")
    require(result["layer"] == check["layer"] and result["returncode"] == check["returncode"] == 0
            and check["fsck"] == digest(output/"fsck.log") and (output/"fsck.log").stat().st_size,
            "wrong fsck or return code")
    inputs = {k: digest(v) for k, v in clients(arch, programs).items()}
    with tempfile.TemporaryDirectory() as tmp:
        binary = Path(tmp)/"probe"
        build(arch, source, binary)
        inputs["probe"] = digest(binary)
        if trace:
            flag = Path(tmp)/"trace"
            flag.write_bytes(b"all\n")
            inputs["etc/glenda.trace"] = digest(flag)
    require(check["inputs"] == inputs and digest(output/"probe") == inputs["probe"], "wrong programs")
    raw = (path/"serial.log").read_bytes()
    require(digest(path/"serial.log") == result["serial"] and b"GLENDA:FAIL" not in raw and
            b"GLENDA:ENVIRONMENT_REAPED" in raw and b"GLENDA:FLUSH status=0" in raw, "bad shutdown")
    return launch, result, sent, inputs, raw


def replay(arch, image, programs, output, legacy, trace):
    launch, result, sent, inputs, raw = verify_boot(
        arch, image, programs, output, trace, "range.c", payload)
    require(len(sent) == 4 and sent[-1]["data"] == "exit 0\n", "unexpected commands")
    rows, evidence = {}, {}
    for i, (cmd, marker) in enumerate(commands(legacy, trace)):
        interval, status = command_interval(sent, raw, cmd)
        text = interval[:status.start()]
        require(status[1] == "0" and text.splitlines().count(marker) == 1, "command failure")
        if i == 2:
            expect = [] if legacy else ["errors", "offsets", "fault", "mapped", "large", "cross"]
            require(re.findall(r"^RANGE_OK (\w+)$", text, re.M) == expect, "missing differential cases")
            continue
        prefix = ("RUST_RANGE", "GO_RANGE")[i]
        require(f"{prefix}_BEGIN {arch if i == 0 else ARCHES[arch]}" in text.splitlines(), "wrong ISA")
        samples = re.findall(rf"^{prefix} (\d+) (\d+) (\d+) (\d+)$", text, re.M)
        count = (6, 4)[i]
        expected = [] if trace else [(k, r, 40 if k < count//2 else 8)
                                     for k in range(count) for r in range(5)]
        require([(int(k), int(r), int(n)) for k, r, n, _ in samples] == expected
                and raw.count((prefix+" ").encode()) == len(samples)
                and all(int(ns) > 0 for *_, ns in samples), "bad samples")
        for k in range(0 if trace else count):
            totals = [int(ns) for key, _, _, ns in samples if int(key) == k]
            n = 40 if k < count//2 else 8
            rows[f"{prefix}_{k}"] = dict(operations=n, total_ns=totals, median_us=median(totals)/(1000*n))
        subset = raw[sent[i]["offset"]:sent[i+1]["offset"]]
        evidence[prefix] = call_evidence(subset, arch, legacy, trace, i == 1)
    return dict(arch=arch, image=launch["image"], serial=result["serial"], legacy=legacy,
                inputs=inputs, fsck=digest(output/"fsck.log"), results=rows, trace=evidence)


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("arch", choices=ARCHES)
    for arg in ("image", "programs", "output"):
        ap.add_argument("--"+arg, required=True, type=Path)
    for arg in ("legacy", "trace", "replay"):
        ap.add_argument("--"+arg, action="store_true")
    args = ap.parse_args()
    params = (args.arch, args.image.resolve(), args.programs.resolve(), args.output.resolve(),
              args.legacy, args.trace)
    if not args.replay:
        run(*params)
    print(json.dumps(replay(*params), indent=2))
