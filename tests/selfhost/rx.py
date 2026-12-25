#!/usr/bin/env python3
"""Run or replay dynamic musl code publication and RX timing."""
import argparse
import json
from pathlib import Path
import re
from statistics import median
import subprocess as sp
import tempfile

from vm import build
from console import Guest, TARGET, command_interval, copy_layer, digest, require

ARCHES = ("aarch64", "riscv64", "x86_64")


def run(arch, image, output):
    output.mkdir(mode=0o700, parents=True, exist_ok=False)
    build(arch, "rx.c", output/"probe")
    with tempfile.TemporaryDirectory(dir=output) as tmp:
        work = Path(tmp)
        disk = work/"root.ext4"
        copy_layer(TARGET/"alpine"/arch/"system.ext4", disk)
        sp.run(["debugfs", "-w", "-f", "-", disk], cwd=work, stdout=sp.DEVNULL,
               input=b"write ../probe /probe\nset_inode_field /probe mode 0100755\n", check=True)
        data = sp.check_output(["debugfs", "-R", "cat /probe", disk], stderr=sp.DEVNULL)
        require(data == (output/"probe").read_bytes(), "wrong guest program")
        with Guest(arch, output/"run", disk, image) as guest:
            guest.expect("/ # ", 180)
            status, text = guest.command("/probe guest", timeout=300, status=None)
            require(status == 0 and "RX_PASS" in text.splitlines(), text[-400:])
            guest.expect("/ # ", 90)
            guest.send("exit 0")
            guest.finish(90)
        with (output/"fsck.log").open("wb") as log:
            sp.run(["e2fsck", "-fn", disk], check=True, stdout=log, stderr=sp.STDOUT)
        check = dict(probe=digest(output/"probe"), layer=digest(disk), fsck=digest(output/"fsck.log"))
        (output/"checks.json").write_text(json.dumps(check, indent=2)+"\n")


def samples(text):
    lines = text.splitlines()
    require([x for x in lines if x.startswith("RX_OK ")] == ["RX_OK boundaries", "RX_OK cow"]
            and lines.count("RX_PASS") == 1 and "RX_FAIL" not in text, "incorrect code")
    values = re.findall(r"^RX_TIME (\d+) (\d+) (\d+) (\d+)$", text, re.M)
    expect = [(k, r, 64 if k < 3 else 4) for k in range(6) for r in range(5)]
    require([(int(k), int(r), int(n)) for k, r, n, _ in values] == expect
            and text.count("RX_TIME ") == len(expect)
            and all(int(ns) > 0 for *_, ns in values), "bad samples")
    rows = []
    for k in range(6):
        totals = [int(ns) for key, _, _, ns in values if int(key) == k]
        count = 64 if k < 3 else 4
        rows.append(dict(total_ns=totals, operations=count, median_us=median(totals)/(1000*count)))
    return rows


def replay(arch, image, output):
    path = output/"run"
    launch, result, sent = [json.loads((path/f).read_bytes()) for f in
                            ("launch.json", "result.json", "input.json")]
    check = json.loads((output/"checks.json").read_bytes())
    cmd = launch["command"]
    require(launch["arch"] == arch and launch["image"] == digest(image/"glenda.img")
            and launch["manifest"] == digest(image/"boot.index")
            and cmd.count("-smp") == 1 and cmd[cmd.index("-smp")+1] == "1"
            and cmd.count("-m") == 1 and cmd[cmd.index("-m")+1] == "2048", "wrong image or VM")
    require(result["layer"] == check["layer"] and result["returncode"] == 0
            and check["fsck"] == digest(output/"fsck.log")
            and b"Pass 5:" in (output/"fsck.log").read_bytes(), "wrong disk check")
    with tempfile.TemporaryDirectory() as tmp:
        binary = Path(tmp)/"probe"
        build(arch, "rx.c", binary)
        require(check["probe"] == digest(binary) == digest(output/"probe"), "wrong program")
    raw = (path/"serial.log").read_bytes()
    require(digest(path/"serial.log") == result["serial"] and b"GLENDA:FAIL" not in raw and
            b"GLENDA:ENVIRONMENT_REAPED" in raw and b"GLENDA:FLUSH status=0" in raw, "bad shutdown")
    require(len(sent) == 2 and sent[-1]["data"] == "exit 0\n", "unexpected commands")
    interval, status = command_interval(sent, raw, "/probe guest")
    require(status[1] == "0", "command failed")
    return dict(arch=arch, image=launch["image"], serial=result["serial"],
                probe=check["probe"], fsck=check["fsck"], results=samples(interval[:status.start()]))


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("arch", choices=ARCHES)
    for arg in ("image", "output"):
        ap.add_argument("--"+arg, required=True, type=Path)
    ap.add_argument("--replay", action="store_true")
    args = ap.parse_args()
    params = (args.arch, args.image.resolve(), args.output.resolve())
    if not args.replay:
        run(*params)
    print(json.dumps(replay(*params), indent=2))
