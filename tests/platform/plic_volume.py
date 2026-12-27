#!/usr/bin/env python3
"""Require RV64 external interrupt delivery for authorized root reads."""
import argparse
import json
from pathlib import Path
import re
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from mixed import image_digest, layout  # noqa: E402
from relocate import ROOT, check, devices, firmware, kernel_args, relocated  # noqa: E402

CASES = (("single", 1), ("moved", 8), ("small", 2), ("pci", None), ("duplicate", None))


def launch(args, out):
    image, disk = args.image.resolve(), args.root.resolve()
    meta = dict(image=image_digest(image), disk=image_digest(disk), size=disk.stat().st_size)
    for name, _ in CASES:
        while args.min_free and int(Path("/proc/meminfo").read_text().split("MemAvailable:")[1].split()[0]) < args.min_free * 1024:
            time.sleep(5)
        dev = devices("riscv64", disk)
        if name == "pci":
            dev = layout("riscv64", disk, None, 1)
        elif name == "moved":
            dev = relocated("riscv64", disk)
        elif name == "small":
            pos, = [i for i, arg in enumerate(dev) if ",drive=root," in arg]
            dev[pos] += ",queue-size=8"
        dev[dev.index("-drive")+1] = "snapshot=on," + dev[dev.index("-drive")+1]
        options = "init=/bin/true glenda.log=audit glenda.blk.irq=1"
        if name == "duplicate":
            options += " glenda.blk.irq=1"
        if name in ("small", "moved"):
            options += " glenda.blk.batch=8"
        with tempfile.TemporaryDirectory() as td, (out / (name + ".log")).open("xb") as f:
            command = firmware("riscv64", image, Path(td), 2) + dev + kernel_args(options, verbose=True)
            sp.run(command + ["-accel", "tcg"], stdin=sp.DEVNULL, stdout=f,
                   stderr=sp.STDOUT, timeout=150, check=True)
        print(name, flush=True)
    check(image_digest(disk) == meta["disk"], "changed source")
    (out / "inputs.json").write_text(json.dumps(meta, indent=2)+"\n")


def trial(log, name, batch, size):
    lines = log.read_text(errors="replace").splitlines()

    def one(prefix, pattern):
        hits = [s for s in lines if s.startswith(prefix)]
        check(len(hits) == 1, "expected one " + prefix)
        m = re.fullmatch(prefix + pattern, hits[0])
        check(m, "malformed " + prefix)
        return lines.index(hits[0]), *map(int, m.groups())

    _, transport, irq = one("GLENDA:RESOURCE instance=1 ", r"virtio=2 transport=(\d+) bdf=\S+ irq=(\d+) .*")
    _, rng = one("GLENDA:RESOURCE instance=3 ", r"virtio=4 .* irq=(\d+) .*")
    hw, boot = one("online=", r"2 boot_hwid=(\d+)")
    ready, = one("GLENDA:ROOT_DEVICE ", f"bytes={size}")
    check(transport == (2 if name == "pci" else 1) and irq != rng, "wrong transport or shared line")
    record = dict(case=name, digest=image_digest(log), irq=irq, hart=boot)
    if not batch:
        reason = "root IRQ unavailable" if name == "pci" else "invalid root IRQ selection"
        abort, = one("GLENDA:BOOT_ABORTED ", r"epoch=\d+ bytes=\d+")
        fail, = one("GLENDA:FAIL ", reason)
        check(ready < abort < fail and not any(s.startswith(("GLENDA:ROOT_READ", "GLENDA:ROOT_IRQ",
              "GLENDA:JOURNAL", "GLENDA:MOUNT", "GLENDA:ENVIRONMENT_REAPED")) for s in lines),
              "silently fell back")
        return record
    chains = size // (4 << 20)
    kicks = chains // batch
    read, ticks, hz = one("GLENDA:ROOT_READ ", rf"bytes={size} ticks=(\d+) hz=(\d+) chains={chains} kicks={kicks} batch={batch}")
    proof, vectors, seq, waits = one("GLENDA:ROOT_IRQ ", rf"hart={boot} irq={irq} batches={kicks} vectors=(\d+) seq=(\d+) waits=(\d+) retired=1")
    check(irq > 0 and ticks and hz and seq >= vectors >= kicks and waits, "no physical progress")
    retirement, = one(f"GLENDA:PLIC_RETIRED irq={irq} ", f"seq={seq} mask=drained unbind=restored")
    rng_done, = one(f"GLENDA:PLIC_RETIRED irq={rng} ", "seq=1 mask=drained unbind=restored")
    check(hw < rng_done < ready < read < retirement < proof < lines.index("GLENDA:JOURNAL status=0")
          < lines.index("GLENDA:MOUNT root=2") < lines.index("GLENDA:CPU_RETIRED count=2")
          < lines.index("GLENDA:FLUSH status=0") < lines.index("GLENDA:ENVIRONMENT_REAPED"),
          "bad retirement order")
    check(not any(s.startswith(("GLENDA:FAIL", "GLENDA:BLOCK_ERROR", "GLENDA:STOP_FAILED"))
                  for s in lines), "driver failure")
    return dict(**record, chains=chains, kicks=kicks, vectors=vectors, seq=seq, waits=waits)


def replay(out):
    meta = json.loads((out / "inputs.json").read_text())
    rows = [trial(out / (name + ".log"), name, width, meta["size"]) for name, width in CASES]
    check(rows[0]["irq"] != rows[1]["irq"], "fixed line")
    return json.dumps(dict(inputs=meta, results=rows), indent=2)+"\n"


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--image", type=Path)
    p.add_argument("--root", type=Path, default=ROOT / "target/alpine/riscv64/base.ext4")
    p.add_argument("--min-free", type=int, default=0, help="minimum available host RAM in MiB")
    mode = p.add_mutually_exclusive_group(required=True)
    mode.add_argument("--report", type=Path)
    mode.add_argument("--replay", type=Path)
    args = p.parse_args()
    if args.replay:
        actual = replay(args.replay)
        check(actual == (args.replay / "summary.json").read_text(), "changed evidence")
        print(actual, end="")
    elif args.image:
        args.report.mkdir(parents=True)
        launch(args, args.report)
        (args.report / "summary.json").write_text(replay(args.report))
    else:
        p.error("--image required")


if __name__ == "__main__":
    main()
