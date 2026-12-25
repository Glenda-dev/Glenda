#!/usr/bin/env python3
"""Run or replay a dynamic musl cross-process transfer benchmark."""
import argparse
import json
from pathlib import Path
import re
from statistics import median
import subprocess as sp
import tempfile

import sys
import time
HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.dont_write_bytecode = True
sys.path.insert(0, str(ROOT/"tests/selfhost"))
from vm import build
from console import Guest, TARGET, command_interval, copy_layer, digest, require

ARCHES = ("aarch64", "riscv64", "x86_64")


def run(arch, image, output):
    output.mkdir(mode=0o700, parents=True, exist_ok=False)
    build(arch, HERE/"transfer.c", output/"probe")
    with tempfile.TemporaryDirectory(dir=output) as tmp:
        work = Path(tmp)
        disk = work/"root.ext4"
        source = TARGET/"alpine"/arch/"system.ext4"
        require(source.stat().st_size == 256 << 20, "wrong root size")
        base = digest(source)
        copy_layer(source, disk)
        sp.run(["debugfs", "-w", "-f", "-", disk], cwd=work, stdout=sp.DEVNULL,
               input=b"write ../probe /probe\nset_inode_field /probe mode 0100755\n", check=True)
        data = sp.check_output(["debugfs", "-R", "cat /probe", disk], stderr=sp.DEVNULL)
        require(data == (output/"probe").read_bytes(), "wrong guest program")
        initial = digest(disk)
        with Guest(arch, output/"run", disk, image) as guest:
            guest.expect("/ # ", 180)
            status, text = guest.command("/probe guest", timeout=300, status=None)
            require(status == 0 and "TR_PASS" in text.splitlines(), text[-400:])
            guest.expect("/ # ", 90)
            guest.send("exit 0")
            guest.finish(90)
        with (output/"fsck.log").open("wb") as log:
            sp.run(["e2fsck", "-fn", disk], check=True, stdout=log, stderr=sp.STDOUT)
        check = dict(base=base, initial=initial, probe=digest(output/"probe"), layer=digest(disk), fsck=digest(output/"fsck.log"))
        (output/"checks.json").write_text(json.dumps(check, indent=2)+"\n")


CASES = [group+"-"+op for group in ("none","local","other")
         for op in ("pread","read","preadv")] + ["other-pwrite"]


def samples(text):
    markers = [line for line in text.splitlines() if line.startswith("TR_")]
    require(markers and markers.pop(0) == "TR_OK dirty" and "TR_FAIL" not in text,
            "failed dirty writeback or transfer")
    rows = []
    for i, name in enumerate(CASES):
        totals = []
        for r in range(5):
            match = markers and re.fullmatch(f"TR_TIME {i} {r} 128 ([1-9][0-9]*)", markers.pop(0))
            require(match, "missing, reordered, or invalid timing")
            totals.append(int(match[1]))
        rows.append(dict(name=name, operations=128, total_ns=totals, median_ns=median(totals)/128))
        if i in (2,5,8,9):
            require(markers and markers.pop(0)==f"TR_OK {i//3}", "missing parent verification")
    require(markers==["TR_PASS"] and text.count("TR_TIME")==50 and text.count("TR_PASS")==1,
            "unexpected sample or final status")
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
    require(launch["layer"] == check["initial"]
            and check["base"] == digest(TARGET/"alpine"/arch/"system.ext4"), "wrong base")
    require(result["layer"] == check["layer"] and result["returncode"] == 0
            and check["fsck"] == digest(output/"fsck.log")
            and b"Pass 5:" in (output/"fsck.log").read_bytes(), "wrong disk check")
    with tempfile.TemporaryDirectory() as tmp:
        binary = Path(tmp)/"probe"
        build(arch, HERE/"transfer.c", binary)
        require(check["probe"] == digest(binary) == digest(output/"probe"), "wrong program")
    raw = (path/"serial.log").read_bytes()
    require(digest(path/"serial.log") == result["serial"] and b"GLENDA:FAIL" not in raw and
            b"GLENDA:ENVIRONMENT_REAPED" in raw and b"GLENDA:FLUSH status=0" in raw, "bad shutdown")
    require(len(sent) == 2 and sent[-1]["data"] == "exit 0\n", "unexpected commands")
    interval, status = command_interval(sent, raw, "/probe guest")
    require(status[1] == "0", "command failed")
    return dict(arch=arch, base=check["base"], image=launch["image"], serial=result["serial"],
                probe=check["probe"], fsck=check["fsck"], results=samples(interval[:status.start()]))


def compare(rows):
    require([x["version"] for x in rows] == list("ABBA") and
            rows[0]["image"] == rows[3]["image"] and rows[1]["image"] == rows[2]["image"],
            "order or version mismatch")
    require(len(rows)==4 and len({r["image"] for r in rows})==2 and
            len({r["serial"] for r in rows})==4 and len({r["probe"] for r in rows})==1
            and len({r["base"] for r in rows})==1, "mixed inputs")
    a,b,c,d = [[x["median_ns"] for x in r["results"]] for r in rows]
    return {name:[round((b[i]/a[i]-1)*100,2),round((c[i]/d[i]-1)*100,2)]
            for i,name in enumerate(CASES)}


def main():
    ap = argparse.ArgumentParser(description=__doc__)
    for arg in ("A","B","output"):
        ap.add_argument("--"+arg, required=True, type=Path)
    ap.add_argument("--replay", action="store_true")
    ap.add_argument("--min-mib", type=int, default=6144)
    ap.add_argument("arch", choices=ARCHES, nargs="+")
    args = ap.parse_args()
    require(len(set(args.arch))==len(args.arch), "duplicate architecture")
    images = {v:getattr(args,v).resolve() for v in "AB"}
    hashes = {v:digest(p/"glenda.img") for v,p in images.items()}
    require(hashes["A"]!=hashes["B"], "identical images")
    output = args.output.resolve()
    if not args.replay:
        output.mkdir(mode=0o700, parents=True, exist_ok=False)
    for arch in args.arch:
        rows=[]
        for j,version in enumerate("ABBA"):
            path=output/arch/f"{j}-{version}"
            image=images[version]
            if not args.replay:
                while int(re.search(r"MemAvailable:\s+(\d+)",Path("/proc/meminfo").read_text())[1])<args.min_mib*1024:
                    time.sleep(5)
                require(digest(image/"glenda.img")==hashes[version], "changed image")
                run(arch,image,path)
            row=replay(arch,image,path)
            require(row["image"]==hashes[version], "mixed boot")
            rows.append(dict(version=version,**row))
        delta=compare(rows)
        record=json.dumps(dict(arch=arch,boots=rows,percent=delta),indent=2)+"\n"
        report=output/arch/"summary.json"
        if args.replay:
            require(report.read_text()==record,"summary mismatch")
        else:
            report.write_text(record)
        print(arch,delta,flush=True)


if __name__=="__main__":
    main()
