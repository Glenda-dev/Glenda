"""Mutate real traces, bypassing the digest check to test semantic validation."""
import argparse
import json
import re
import tempfile
from pathlib import Path

from run import ipi, observe


def reject(arch, source, target, archive, cycle):
    observe(arch, source, archive=archive, cycle=cycle)
    clean = source.read_text(errors="replace")
    mutations = [
        (r"GSC_PAIR cpu=0", "GSC_PAIR cpu=1"),
        (r"peer=\d+", "peer=0"),
        (r"spent=\d+", "spent=0"),
        (r"GSC_RUN cpu=1", "GSC_RUN cpu=0"),
        (r"decision=2 ", "decision=1 "),
        (r"seq=13 ", "seq=5 "),
        (r"progress=\d+ ipi=1", "progress=0 ipi=1"),
        (r"ipi=1", "ipi=0"),
        (r"tail=4 ", "tail=2 "),
        (r"wakes=2", "wakes=1"),
        (r"ticket=\d+", "ticket=0"),
        (r"GSC_MOVE from=0 to=1", "GSC_MOVE from=0 to=0"),
        (r"revoke=drained", "revoke=pending"),
        (r"delegated=\d+", "delegated=0"),
        (r"event=\d+ revoke", "event=1234 revoke"),
        (r"GLENDA:GSC1 .*", ""),
    ]
    if not archive:
        mutations.extend([
            (r"epoch=2 dec=", "epoch=1 dec="),
            (r"started=0 online=1", "started=0 online=2"),
            (r"started=1 online=2", "started=1 online=1"),
            (r"reference=\d+", "reference=0"),
            (r"cleared=2", "cleared=1"),
        ])
    if cycle:
        mutations.extend([
            (r"CPU_CYCLE cpu=\d+", "CPU_CYCLE cpu=2"),
            (r"off=\d+ on=", "off=0 on="),
            (r"on=\d+ epoch=4", "on=0 epoch=4"),
            (r"epoch=4 drained=", "epoch=2 drained="),
            (r"drained=2", "drained=1"),
            (r"timer_ticks=\d+", "timer_ticks=0"),
            (r"ipis=2", "ipis=1"),
            (r"offline_kick=denied", "offline_kick=accepted"),
            (r"stale=denied", "stale=accepted"),
            (r"GLENDA:CPU_CYCLE .*", ""),
        ])
    for pattern, replacement in mutations:
        changed, count = re.subn(pattern, replacement, clean, count=1)
        if count != 1 or changed == clean:
            raise AssertionError("trace has no matching field " + pattern)
        target.write_text(changed)
        try:
            observe(arch, target, archive=archive, cycle=cycle)
        except RuntimeError:
            continue
        raise AssertionError("accepted " + pattern)
    return len(mutations)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path)
    parser.add_argument("--arch", choices=ipi.PLATFORMS)
    args = parser.parse_args()
    saved = json.loads((args.report / "results.json").read_text())
    archive = all("bootstrap" not in row for row in saved)
    cycle = any("cycle_cpu" in row for row in saved)
    with tempfile.TemporaryDirectory() as tmp:
        arches = [args.arch] if args.arch else list(ipi.PLATFORMS)
        for arch in arches:
            count = reject(arch, args.report / f"{arch}.log", Path(tmp) / "mutated.log", archive, cycle)
            print(arch, "rejected", count, "mutations")


if __name__ == "__main__":
    main()
