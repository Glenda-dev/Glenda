#!/usr/bin/env python3
"""Replay rotating TCG rounds for a single image, without launching VMs."""
import argparse
import json
from pathlib import Path
import re
from statistics import median
import subprocess as sp
import sys
import tempfile

sys.dont_write_bytecode = True
from report import checked_file, compare, digest, require, unique_object
from console import PLATFORMS, TARGET, TRACE, clean, clean_interval

ARCHES = compare.THREE
CPU = {"aarch64": "cortex-a72", "riscv64": "rv64", "x86_64": "max", "loongarch64": "la464"}
AUX = (3, 4, 5, 6, 7, 8, 9, 11, 12, 13, 14, 16, 17, 23, 25, 26, 31, 0)


def load(path):
    return json.loads(path.read_bytes(), object_pairs_hook=unique_object)


def check_serial(arch, raw, inputs, *, rseq=False):
    aux = (*AUX[:-1], 27, 28, 0) if rseq else AUX
    events = list(TRACE.finditer(raw))
    require(len(events) == raw.count(b"GLENDA:TRACE") and
            [int(e[2]) for e in events] == [1020]*len(aux) + [1001, 1002, 1000, 1003]
            and tuple(int(e[3], 16) for e in events[:-4]) == aux
            and all(e[1] == b"1" for e in events) and events[-2].end() <= inputs[0]["offset"]
            and events[-1].start() >= inputs[-1]["offset"] and events[-1].group(3, 4) == (b"1", b"0")
            and int(events[-2][3], 16) == (158 if arch == "x86_64" else 96), "wrong PID 1 trace")
    if rseq:
        require([int(e[4], 16) for e in events if int(e[2]) == 1020 and int(e[3], 16) in (27, 28)]
                == [28, 32], "wrong rseq size or alignment")
    text = clean(raw)
    require(text.count(b"GLENDA:ENTRY\n") == text.count(b"GLENDA:ENVIRONMENT_REAPED") == 1
            and not re.search(rb"GLENDA:(FAIL|DENIED|BLOCK_ERROR|FLUSH status=(?!0\n))", text),
            "boot or storage failure")
    for row in inputs:
        require(clean_interval(raw, row["offset"]).removeprefix(b"/ # ").startswith(row["data"].encode()), "wrong command echo")
    tail = clean_interval(raw, inputs[-1]["offset"])
    require(b"GLENDA:FLUSH status=0\n" in tail and b"GLENDA:MEMORY_RETURNED bytes=" in tail
            and tail.endswith(b"GLENDA:ENVIRONMENT_REAPED\n"), "incomplete shutdown")
    return len(events)


def check_media(arch, launch, image, manifest):
    cmd = launch["command"]
    drives = [cmd[i+1] for i, opt in enumerate(cmd) if opt == "-drive"]
    require(len(drives) == 4 and drives[2] == f"if=none,format=raw,readonly=on,id=esp,file={image}"
            and launch["manifest"] == manifest and launch["uefi"] == PLATFORMS[arch][1],
            "wrong boot media")
    require(cmd.count("-cpu") == cmd.count("-machine") == cmd.count("-smp") == cmd.count("-m") == 1
            and cmd[cmd.index("-cpu")+1] == CPU[arch] and "-enable-kvm" not in cmd
            and cmd.count("-accel") <= 1 and "TCG" in compare.guest.backend(arch, cmd), "wrong CPU or backend")


def collect(base, arch, n, image, manifest, expected, *, rseq=False):
    path = base / str(n) / arch
    for name in (*compare.FILES, "bench", "run/console.log"):
        file = checked_file(base, path / name)
        if file.suffix == ".json":
            load(file)  # Refuse duplicate fields before compare.read_boot parses them.
    data, identity, source = compare.read_boot(arch, path, base)
    require(all(data[k] == v for k, v in expected.items()), "changed image, fixture or workload")
    require(not source["enosys"] and source["checkpoints"] and data["checkpoints"] == source["checkpoints"],
            "ENOSYS or missing checkpoints")
    run = path / "run"
    launch, result, inputs = (load(run / f"{k}.json") for k in ("launch", "result", "input"))
    check_media(arch, launch, image, manifest)
    raw = (run / "serial.log").read_bytes()
    require(clean(raw) == (run / "console.log").read_bytes(), "console mismatch")
    traces = check_serial(arch, raw, inputs, rseq=rseq)
    idle = data["idle"]
    require(set(idle) == {"cpu_ticks", "clk_tck", "wall_ns", "host_core_percent"}
            and all(type(idle[k]) is int for k in ("cpu_ticks", "clk_tck", "wall_ns"))
            and abs((inputs[2]["ms"] - inputs[1]["ms"]) * 10**6 - idle["wall_ns"]) < 10**7,
            "invalid idle interval")
    require(all(re.fullmatch("[0-9a-f]{64}", row["layer"]) for row in (launch, result)), "bad layer")
    evidence = dict(round=n, initial_layer=launch["layer"], final_layer=result["layer"],
                    trace_records=traces, checkpoints=source["checkpoints"], idle=idle,
                    sha256={Path(k).stem: v for k, v in source["sha256"].items()})
    return data, identity, evidence


def measurements(runs):
    result = {}
    for name, (count, size) in compare.guest.CASES.items():
        cases = [r["results"][name] for r in runs]
        values = [case["median_ns"] for case in cases]
        result[name] = dict(operations=count, bytes_per_op=size,
                            samples_total_ns=[[s[3] for s in case["samples"]] for case in cases],
                            boot_median_ns_per_op=values, median_ns_per_op=median(values))
    return result


def round_order(log, records, arches=ARCHES):
    # guest.py prints one e2fsck version line, 13 rows and an idle row per boot.
    lines = log.splitlines()
    stride = len(compare.guest.CASES) + 2
    order = []
    require(len(lines) == len(arches)*stride, "incomplete or repeated round")
    for i in range(0, len(lines), stride):
        arch = lines[i+1].split()[0]
        require(arch in arches and arch not in order and lines[i].startswith("e2fsck "), "bad round order")
        order.append(arch)
        for j, name in enumerate(compare.guest.CASES, 1):
            row = records[arch]["results"][name]
            expected = f"{arch} {name} {row['median_ns']/1000:.3f} us/op"
            if row["mib_s"]:
                expected += f" {row['mib_s']:.2f} MiB/s"
            require(lines[i+j].rstrip() == expected, "round log and samples disagree")
        require(lines[i+stride-1] == f"{arch} sleep 3 {records[arch]['idle']['host_core_percent']:.2f}% host CPU",
                "round idle mismatch")
    return order


def check_orders(orders, targets):
    require(len(orders) == len(targets) and all(len(row) == len(targets) and set(row) == set(targets)
                                               for row in orders)
            and all(len(set(column)) == len(targets) for column in zip(*orders)), "unbalanced launch order")


def summary(root, image, revision, host_cpu, loongarch64=False):
    targets = compare.SUPPORTED if loongarch64 else ARCHES
    numbers = range(1, len(targets) + 1)
    base = root.resolve(strict=True)
    require(re.fullmatch("[a-f0-9]{40}", revision) and host_cpu >= 0, "invalid revision or CPU")
    workload = sp.check_output(["git", "show", revision + ":tests/bench/workload.c"], cwd=TARGET.parent)
    require(workload == Path(__file__).with_name("workload.c").read_bytes(), "wrong workload revision")
    require({p.name for p in base.iterdir() if p.is_dir()} == set(map(str, numbers)), "wrong rounds")
    for n in numbers:
        require({p.name for p in (base / str(n)).iterdir() if p.is_dir()} == set(targets), "wrong ISA set")
    disk = image.resolve(strict=True) / "glenda.img"
    image_sha, manifest = digest(disk), digest(disk.parent / "boot.index")
    arches, rounds = {}, {n: {} for n in numbers}
    for arch in targets:
        fixture = TARGET / "alpine" / arch
        source = digest(fixture / "system.ext4")
        require(load(fixture / "system/manifest.json")["initial_sha256"] == source, "changed fixture")
        with tempfile.TemporaryDirectory() as temp:
            binary = Path(temp) / "bench"
            compare.guest.compile_workload(arch, binary)
            expected = dict(image_sha256=image_sha, binary_sha256=digest(binary), fixture_sha256=source)
        boots = []
        identity = None
        for n in numbers:
            data, current, evidence = collect(base, arch, n, disk, manifest, expected, rseq=loongarch64)
            require(identity is None or identity == current, "changed benchmark identity")
            identity = current
            rounds[n][arch] = data
            boots.append(evidence)
        version = identity["qemu"].split()[3]
        require(re.fullmatch(r"\d+\.\d+\.\d+", version), "invalid QEMU version")
        arches[arch] = dict(cpu=CPU[arch], qemu=version, backend=identity["backend"], fixture_sha256=source,
                            binary_sha256=expected["binary_sha256"], boots=boots,
                            workloads=measurements([rounds[n][arch] for n in numbers]))
    boots = [b for a in arches.values() for b in a["boots"]]
    count = len(targets) * len(numbers)
    require(len({b["sha256"]["serial"] for b in boots}) == count and
            len({b[k] for b in boots for k in ("initial_layer", "final_layer")}) == 2 * count, "duplicate boot")
    orders = [round_order(checked_file(base, base / f"{n}.log").read_text(), rounds[n], targets) for n in numbers]
    check_orders(orders, targets)
    context = dict(host_cpu=host_cpu)
    if not loongarch64:
        # The archived three-round series recorded these concurrent tasks.
        context.update(exclusive=False, concurrent=["io", "builds"])
    return dict(revision=revision, image_sha256=image_sha, manifest_sha256=manifest,
                workload_sha256=digest(Path(__file__).with_name("workload.c")), clock="CLOCK_MONOTONIC",
                operator_context=context,
                launch_orders=orders, arches=arches)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path)
    parser.add_argument("--image", type=Path, required=True)
    parser.add_argument("--loongarch64", action="store_true", help="require four ISAs and four rotating rounds")
    parser.add_argument("--revision", required=True)
    parser.add_argument("--host-cpu", type=int, required=True, help="operator-reported affinity under concurrent load")
    print(json.dumps(summary(**vars(parser.parse_args())), indent=2, allow_nan=False))
