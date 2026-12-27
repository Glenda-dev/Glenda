#!/usr/bin/env python3
"""Reject contradictory frame evidence independently of the log digest."""
import argparse
from pathlib import Path
import re
import sys
import tempfile

sys.dont_write_bytecode = True
from cycle_witness import check, witness  # noqa: E402


def exercise(out, cpu):
    elf = out / f"compute-{cpu}.elf"
    log = out / f"compute-{cpu}.log"
    witness(log, "compute", cpu, elf)
    source = log.read_text()
    request = next(s for s in source.splitlines() if s.startswith("GLENDA:DRAIN_REQUEST "))
    ipi = next(s for s in source.splitlines() if " trap=ipi " in s)
    skip = next(s for s in source.splitlines() if " trap=skipped " in s)
    first = re.search(r"first=(\d+)", request)[1]
    grant = re.search(r"grant=(\d+)", ipi)[1]
    authorized = next(s for s in source.splitlines() if " allowed=1" in s)
    refused = next(s for s in source.splitlines() if " allowed=0" in s)
    changes = [
        (authorized, "allowed=1", "allowed=0"),
        (refused, "allowed=0", "allowed=1"),
        (refused, r"grant=\d+", f"grant={grant}"),
        (request, r"second=\d+", f"second={first}"),
        (request, r"sent=1", "sent=0"),
        (request, r"tid=\d+", "tid=0"),
        (request, r"grant=\d+", f"grant={int(grant)+256}"),
        (ipi, r"pc=0x[0-9a-f]+", "pc=0x1"),
        (ipi, r"due=\d+", "due=1"),
        (ipi, r"trap=ipi", "trap=call"),
        (ipi, r"end=\d+", "end=1"),
        (ipi, r"sealed=1", "sealed=0"),
        (skip, r"end=0", "end=1"),
        (skip, r"grant=\d+", f"grant={grant}"),
    ]
    with tempfile.TemporaryDirectory() as td:
        fake = Path(td) / "altered.log"
        for line, pattern, new in changes:
            changed = source.replace(line, re.sub(pattern, new, line))
            check(source != changed, "no mutation")
            fake.write_text(changed)
            try:
                witness(fake, "compute", cpu, elf)
            except RuntimeError:
                continue
            raise RuntimeError(f"accepted {pattern} to {new}")
    return len(changes)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path)
    args = parser.parse_args()
    print(sum(exercise(args.report, i) for i in range(2)), "mutations rejected")
