#!/usr/bin/env python3
"""Exercise GIC evidence checks without changing the source report."""
import argparse
import json
from pathlib import Path
import re
import shutil
import sys
import tempfile

sys.dont_write_bytecode = True
from plic_runtime import ARM_CASES, check, parse, replay  # noqa: E402


def negative(source):
    meta = json.loads((source / "inputs.json").read_text())
    check(meta["arch"] == "aarch64", "need an ARM runtime report")
    check(replay(source) == (source / "summary.json").read_text(), "changed source")
    cases = {key: (count, mode) for key, count, mode in ARM_CASES}
    mutations = (
        ("four", "ROOT_IRQ mpidr=3", "ROOT_IRQ mpidr=0"),
        ("four", "ROOT_IRQ mpidr=3 irq=48", "ROOT_IRQ mpidr=3 irq=49"),
        ("eight", r"batches=8 vectors=\d+", "batches=8 vectors=0"),
        ("four", "retired=1 zeroed=1", "retired=1 zeroed=0"),
        ("one", "IO_RECEIPT ticket=2 ", "IO_RECEIPT ticket=3 "),
        ("one", "IO_CPU cpu=0 mpidr=0", "IO_CPU cpu=0 mpidr=1"),
        ("two", r"IO_RETIRED tickets=\d+", "IO_RETIRED tickets=0"),
        ("two", r"private=\d+", "private=0"),
        ("legacy-auto", "IO_FALLBACK", "MISSING"),
        ("legacy-strict", "block SPI unavailable", "unrelated failure"),
        ("offline", "FAIL root CPU unavailable", "ENVIRONMENT_REAPED"),
        ("poll", "ROOT_READ", "ROOT_IRQ"),
        ("preload", r"(GLENDA:ROOT_READ [^\n]+\n)(GLENDA:ROOT_IRQ [^\n]+\n)(GLENDA:ROOT_CONTEXT [^\n]+\n)", r"\3\1\2"),
    )
    with tempfile.TemporaryDirectory() as td:
        out = Path(td)
        for name, pattern, replacement in mutations:
            log = name + ".log"
            changed, n = re.subn(pattern, replacement, (source / log).read_text(errors="replace"), count=1)
            check(n == 1, f"no match for {pattern}")
            (out / log).write_text(changed)
            for ext in (".bin", ".fsck"):
                path = source / (name + ext)
                if path.exists():
                    shutil.copyfile(path, out / path.name)
            try:
                parse(out, name, *cases[name], meta["size"], meta["arch"])
            except (RuntimeError, ValueError):
                continue
            raise RuntimeError(f"accepted {pattern}")
    print(f"rejected {len(mutations)} changed GIC records")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path)
    negative(parser.parse_args().report)
