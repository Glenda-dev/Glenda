"""File views, sparse fork ranges, COW and reclamation on a private Debian disk."""
import argparse
from pathlib import Path
import re
import sys
import tempfile

import cpu_affinity

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "smp"))
from run import BASE, build  # noqa: E402


def steps(n, case="views"):
    return [(case, "cp /opt/smp.py /root/check && chmod 700 /root/check && /root/check",
             case.upper() + "-PASS", 0),
            ("sync", "sync", None, 0)]


def retired(raw, count):
    c = cpu_affinity.c
    lines = c.clean(raw).splitlines()
    drains = [line for line in lines if line.startswith(b"GLENDA:CPU_DRAIN")]
    c.require(len(drains) == count, "missing CPU completion data")
    for cpu, line in enumerate(drains):
        c.require(re.fullmatch(rb"GLENDA:CPU_DRAIN cpu=%d issued=(\d+) posted=\1 received=\1 discarded=0" % cpu, line),
                  "completion mismatch")
    for key in (b"USER_COW faults", b"MEMORY_RETURNED bytes"):
        prefix = b"GLENDA:" + key
        fields = [line for line in lines if line.startswith(prefix)]
        c.require(len(fields) == 1 and re.fullmatch(prefix + rb"=[1-9]\d*", fields[0]),
                  "missing COW or memory reclamation")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=cpu_affinity.c.ARCH)
    parser.add_argument("--cpus", choices=(1, 2, 4, 8), type=int, default=4)
    parser.add_argument("--sysroot", type=Path)
    parser.add_argument("--case", choices=("views", "ranges"), default="views")
    for option in ("disk", "image", "output"):
        parser.add_argument("--" + option, type=Path, required=True)
    parser.add_argument("--replay", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        app = Path(tmp) / "file_views"
        src = "file_views.c" if args.case == "views" else "fork_ranges.c"
        build(args.sysroot or BASE / args.arch / "probe-sysroot", app, args.arch, HERE / src)
        cpu_affinity.run(args, probe=app.read_bytes(), plan=lambda n: steps(n, args.case))
        if args.case == "ranges":
            retired((args.output / "boot/serial.log").read_bytes(), args.cpus)
