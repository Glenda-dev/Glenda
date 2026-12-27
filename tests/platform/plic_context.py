#!/usr/bin/env python3
"""RV64 TCG supervisor PLIC routing, boot-only GHW1 compatibility and teardown."""

import argparse
import json
from pathlib import Path
import re
import shutil
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from mixed import image_digest  # noqa: E402
from relocate import ROOT, check, devices, firmware, kernel_args  # noqa: E402

CASES = (
    ("boot", 2, 0, None),
    ("second", 2, 1, None),
    ("fourth", 4, 3, None),
    ("outside", 2, 2, "root CPU unavailable"),
    ("duplicate", 2, 1, "invalid root IRQ selection"),
    ("no-irq", 2, 1, "root CPU without IRQ"),
    ("legacy-boot", 2, 0, None),
    ("legacy-second", 2, 1, "root context unavailable"),
)


def launch(args, out):
    image, disk = args.image.resolve(), args.root.resolve()
    meta = dict(image=image_digest(image), disk=image_digest(disk), size=disk.stat().st_size,
                legacy_loader=image_digest(args.legacy_loader))
    with tempfile.TemporaryDirectory() as td:
        old = Path(td) / "legacy.img"
        shutil.copyfile(image, old)
        sp.run(["mcopy", "-o", "-i", f"{old}@@1048576", args.legacy_loader,
                "::/EFI/BOOT/BOOTRISCV64.EFI"], check=True)
        meta["legacy_image"] = image_digest(old)
        check(meta["legacy_image"] != meta["image"], "unchanged loader")
        (out / "inputs.json").write_text(json.dumps(meta, indent=2)+"\n")
        for name, count, index, _ in CASES:
            while args.min_free and int(Path("/proc/meminfo").read_text().split(
                    "MemAvailable:")[1].split()[0]) < args.min_free * 1024:
                time.sleep(5)
            options = f"init=/bin/true glenda.log=audit glenda.blk.batch=8 glenda.blk.cpu={index}"
            if name != "no-irq":
                options += " glenda.blk.irq=1"
            if name == "duplicate":
                options += " glenda.blk.irq=1"
            medium = old if name.startswith("legacy-") else image
            with tempfile.TemporaryDirectory() as work, (out / (name + ".log")).open("xb") as f:
                cmd = firmware("riscv64", medium, Path(work), count)
                cmd += devices("riscv64", disk, snapshot=True) + kernel_args(options, verbose=True)
                sp.run(cmd + ["-accel", "tcg"], stdin=sp.DEVNULL, stdout=f,
                       stderr=sp.STDOUT, timeout=150, check=True)
            print(name, flush=True)
    check(image_digest(disk) == meta["disk"] and image_digest(image) == meta["image"],
          "changed source")


def trial(log, name, count, index, reason, size):
    lines = log.read_text(errors="replace").splitlines()

    def one(prefix, pattern):
        hits = [s for s in lines if s.startswith(prefix)]
        check(len(hits) == 1, f"{name} expected one {prefix}")
        m = re.fullmatch(prefix + pattern, hits[0])
        check(m, f"{name} malformed {prefix}")
        return lines.index(hits[0]), *map(int, m.groups())

    _, irq = one("GLENDA:RESOURCE instance=1 ", r"virtio=2 transport=1 bdf=0x0 irq=(\d+) .*")
    _, rng = one("GLENDA:RESOURCE instance=3 ", r"virtio=4 .* irq=(\d+) .*")
    hw, boot = one("online=", rf"{count} boot_hwid=(\d+)")
    ready, = one("GLENDA:ROOT_DEVICE ", f"bytes={size}")
    check(irq > 0 and irq != rng and hw < ready, "wrong line or premature access")
    record = dict(case=name, digest=image_digest(log), cpu=index, irq=irq, boot=boot)
    if not reason or name == "duplicate":
        close, hart, erased = one("GLENDA:ROOT_CONTEXT ",
                                  rf"cpu={index} hart=(\d+) retired=1 zeroed=1 bytes=(\d+)")
        check((boot == hart) == (index == 0) and hart < count and erased and erased % 4096 == 0,
              "wrong CPU or invalid cleanup")
        record.update(hart=hart, erased=erased)
    else:
        check(not any(s.startswith("GLENDA:ROOT_CONTEXT") for s in lines), "unexpected root")
    if reason:
        abort, = one("GLENDA:BOOT_ABORTED ", r"epoch=\d+ bytes=\d+")
        fail, = one("GLENDA:FAIL ", reason)
        if name == "duplicate":
            check(ready < close < abort, "late discard")
        check(ready < abort < fail and not any(s.startswith(("GLENDA:ROOT_READ", "GLENDA:ROOT_IRQ",
              "GLENDA:JOURNAL", "GLENDA:MOUNT", "GLENDA:ENVIRONMENT_REAPED")) for s in lines),
              "silently fell back")
        return dict(**record, rejection=reason)
    chains = size // (4 << 20)
    kicks = chains // 8
    read, ticks, hz = one("GLENDA:ROOT_READ ", rf"bytes={size} ticks=(\d+) hz=(\d+) chains={chains} kicks={kicks} batch=8")
    proof, vectors, seq, waits = one("GLENDA:ROOT_IRQ ", rf"hart={hart} irq={irq} batches={kicks} vectors=(\d+) seq=(\d+) waits=(\d+) retired=1")
    check(ticks and hz and seq >= vectors >= kicks > 0 and waits, "no physical progress")
    retirement, = one(f"GLENDA:PLIC_RETIRED irq={irq} ", f"seq={seq} mask=drained unbind=restored")
    rng_done, = one(f"GLENDA:PLIC_RETIRED irq={rng} ", "seq=1 mask=drained unbind=restored")
    check(hw < rng_done < ready < read < retirement < proof < close < lines.index("GLENDA:JOURNAL status=0")
          < lines.index("GLENDA:MOUNT root=2") < lines.index(f"GLENDA:CPU_RETIRED count={count}")
          < lines.index("GLENDA:FLUSH status=0") < lines.index("GLENDA:ENVIRONMENT_REAPED"),
          "bad retirement order")
    check(not any(s.startswith(("GLENDA:FAIL", "GLENDA:BLOCK_ERROR", "GLENDA:STOP_FAILED"))
                  for s in lines), "driver failure")
    return dict(**record, chains=chains, kicks=kicks, vectors=vectors, seq=seq, waits=waits)


def replay(out):
    meta = json.loads((out / "inputs.json").read_text())
    rows = [trial(out / (case[0] + ".log"), *case, meta["size"]) for case in CASES]
    return json.dumps(dict(inputs=meta, results=rows), indent=2)+"\n"


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--image", type=Path)
    p.add_argument("--legacy-loader", type=Path)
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
    elif args.image and args.legacy_loader:
        args.report.mkdir(parents=True)
        launch(args, args.report)
        (args.report / "summary.json").write_text(replay(args.report))
    else:
        p.error("--image and --legacy-loader required")


if __name__ == "__main__":
    main()
