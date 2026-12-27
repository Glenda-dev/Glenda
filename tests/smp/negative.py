#!/usr/bin/env python3
"""Check that replay rejects altered evidence from a completed live run."""

import argparse
from pathlib import Path
import re
import sys
import tempfile

sys.dont_write_bytecode = True
from run import parse, report  # noqa: E402


def negative(directory):
    arch = report(directory)["parameters"]["arch"]
    source = (directory / "round-0-8.log").read_text(errors="replace")
    if "GLENDA:DISPATCH_SET " in source:
        return symmetric_negative(source, arch)
    (group,) = re.findall(r"^GLENDA:USER_GROUP batch=\d+ width=8 .*", source, re.M)
    batch, _, slot, tid, _, start, end = re.findall(r"=(0x[0-9a-f]+|\d+)", group)
    peers = re.findall(rf"^GLENDA:USER_PEER batch={batch} .*", source, re.M)
    first = peers[0]
    changes = {
        "missing-peer": source.replace(first, ""),
        "repeated-peer": source.replace(peers[1], first),
        "bsp-slot": source.replace(first, re.sub(r"slot=\d+", f"slot={slot}", first)),
        "bsp-tid": source.replace(first, re.sub(r"tid=\d+", f"tid={tid}", first)),
        "disjoint": source.replace(
            first, re.sub(r"start=\d+ end=\d+", f"start={end} end={int(end) + 1}", first)
        ),
        "no-duration": source.replace(group, group.replace(f"end={end}", f"end={start}")),
        "invalid-root": source.replace(group, re.sub("root=0x[0-9a-f]+", "root=0x0", group)),
        "wrong-work": source.replace("visits=384", "visits=383"),
        "wrong-result": source.replace("sum=207360028", "sum=207360029"),
        "missing-flush": source.replace("GLENDA:FLUSH status=0", "GLENDA:FLUSH status=1"),
        "no-preemption": re.sub(r"timers=\d+", "timers=0", source),
        "no-overlap": re.sub(r"overlap_ns=\d+", "overlap_ns=0", source),
    }
    if arch == "loongarch64":
        changes.update({
            "wrong-ap-root": re.sub(r"(GLENDA:AP index=1 cpuid=1 root=)0x[0-9a-f]+", r"\g<1>0x1000", source),
            "wrong-cpuid": source.replace("cpuid=7 ", "cpuid=6 "),
            "missing-irq": source.replace("timer=irq", "timer=none"),
            "wrong-stack": source.replace("stack=private", "stack=shared"),
            "missing-retire": source.replace("AP_RETIRED", "AP_MISSING"),
            "missing-park": source.replace("AP_PARK", "AP_BUSY"),
        })
    reject(source, changes, arch)


def symmetric_negative(source, arch):
    first, second, *rest = re.findall(r"^GLENDA:CPU_SPAN .*", source, re.M)
    def check(field):
        return re.search(field + r"=(\d+)", second)[1]
    changes = {f"duplicate-{key}": source.replace(first, re.sub(key+r"=\d+", f"{key}={check(key)}", first))
               for key in ("cpu", "tid", "slot", "decision")}
    changes.update({
        "missing-core": source.replace(first, ""),
        "invalid-root": source.replace(first, re.sub("root=0x[0-9a-f]+", "root=0x0", first)),
        "no-overlap": source.replace(first, re.sub("start=[0-9]+", "start="+check("end"), first)),
        "missing-work": source.replace("CPU_WORK cpu=1 ", "MISSING cpu=1 "),
        "zero-service": source.replace("services=", "services=0 dropped="),
        "missing-timing": source.replace("CPU_TIME cpu=3 ", "LOST cpu=3 "),
        "wrong-work": source.replace("visits=384", "visits=383"),
        "wrong-result": source.replace("sum=207360028", "sum=207360029"),
        "missing-flush": source.replace("GLENDA:FLUSH status=0", "GLENDA:FLUSH status=1"),
        "no-preemption": re.sub(r"timers=\d+", "timers=0", source),
        "retirement": source.replace("CPU_RETIRED count=8", "CPU_RETIRED count=7"),
        "width": source.replace("CPU_OVERLAP width=8", "CPU_OVERLAP width=7"),
        "wrong-mask": source.replace("offline=256", "offline=1"),
    })
    reject(source, changes, arch)


def reject(source, changes, arch):
    with tempfile.TemporaryDirectory() as d:
        log = Path(d) / "altered.log"
        for name, data in changes.items():
            if data == source:
                raise ValueError("no mutation " + name)
            log.write_text(data)
            try:
                parse(log, 8, arch)
            except RuntimeError:
                continue
            raise ValueError("accepted " + name)
    print("rejected", len(changes), *changes)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    negative(parser.parse_args().directory)
