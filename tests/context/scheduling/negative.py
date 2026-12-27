"""Mutate real traces, bypassing the digest check to test semantic validation."""
import argparse
import json
import re
import tempfile
from pathlib import Path

from run import ipi, observe


def reject(arch, source, target, archive):
    observe(arch, source, archive=archive)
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
    for pattern, replacement in mutations:
        changed, count = re.subn(pattern, replacement, clean, count=1)
        if count != 1 or changed == clean:
            raise AssertionError("trace has no matching field " + pattern)
        target.write_text(changed)
        try:
            observe(arch, target, archive=archive)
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
    with tempfile.TemporaryDirectory() as tmp:
        arches = [args.arch] if args.arch else list(ipi.PLATFORMS)
        for arch in arches:
            count = reject(arch, args.report / f"{arch}.log", Path(tmp) / "mutated.log", archive)
            print(arch, "rejected", count, "mutations")


if __name__ == "__main__":
    main()
