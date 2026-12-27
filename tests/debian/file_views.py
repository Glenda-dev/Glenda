"""Private read-only file views, COW and reclamation on a private Debian disk."""
import argparse
from pathlib import Path
import sys
import tempfile

import cpu_affinity

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "smp"))
from run import BASE, build  # noqa: E402


def steps(n):
    return [("views", "cp /opt/smp.py /root/check && chmod 700 /root/check && /root/check",
             "VIEWS-PASS", 0),
            ("sync", "sync", None, 0)]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=cpu_affinity.c.ARCH)
    parser.add_argument("--cpus", choices=(1, 2, 4, 8), type=int, default=4)
    parser.add_argument("--sysroot", type=Path)
    for option in ("disk", "image", "output"):
        parser.add_argument("--" + option, type=Path, required=True)
    parser.add_argument("--replay", action="store_true")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        app = Path(tmp) / "file_views"
        build(args.sysroot or BASE / args.arch / "probe-sysroot", app, args.arch, HERE / "file_views.c")
        cpu_affinity.run(args, probe=app.read_bytes(), plan=steps)
