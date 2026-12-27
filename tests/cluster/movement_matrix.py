"""Run a native matrix with the four init programs assembled by control.sh."""
import argparse
from itertools import product
import json
import os
from pathlib import Path
import subprocess
import sys

import evidence
import move_report


def trials(work, rc):
    if work == "admission" and not rc:
        raise ValueError("admission requires an isolated RC grant")
    modes = (2, 3) if work == "admission" else ((1, 2, 3) if rc else (1,))
    variants = move_report.VARIANTS
    layouts = (work != "shared",)
    if work in ("admission", "scale"):
        variants = ("move-claim",)
    if work == "scale":
        modes, layouts = ((1, 2) if rc else (1,)), (False, True)
    for arch, private, mode, variant in product(evidence.ISAS, layouts, modes, variants):
        counts = (0,)
        if work == "scale":
            counts = (1, 100000) if (mode == 1) != private else (100000, 1)
        for count in counts:
            name = f"{arch}-{variant}-{'private' if private else 'shared'}-{mode}"
            flags = [arch, "--cold-only", "--workload", variant, "--transfer", str(mode)]
            if mode != 1:
                flags.extend(["--profile", "1", "--allow-isolated-rc"])
            if private:
                flags.append("--private-memory")
            if work == "admission":
                flags.append("--private-holds")
            if count:
                flags.extend(["--fs-handles", str(count)])
                name += f"-{count}"
            yield name, flags


def run(work, out, fabric, rc):
    version = os.environ["GLENDA_REVISION"]
    reference = None
    folders = []
    common = ["--glenda", out / "glenda", "--root", out / "root", "--timeout", "390", "--rxe", fabric]
    for name, flags in trials(work, rc):
        folder = out / name
        print("Starting", name, flush=True)
        subprocess.run([sys.executable, "-B", "tests/cluster/run.py", *flags, *common, "--report", folder], check=True)
        info = json.loads((folder / "membership.json").read_bytes())
        build = evidence.check_inputs(info["build"])
        if reference is None:
            reference = build
        evidence.require(build == reference and build["revision"] == version, "changed source or launcher")
        folders.append(folder)
    checker = "scale_report.py" if work == "scale" else "move_report.py"
    checks = ["--matrix"] if rc else []
    if work in ("private", "admission"):
        checks.append("--private-memory")
    if work == "admission":
        checks.append("--private-holds")
    with (out / "summary.tmp").open("xb") as output:
        subprocess.run([sys.executable, "-B", Path(__file__).with_name(checker), *checks, *folders],
                       stdout=output, check=True)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("workload", choices=("shared", "private", "scale", "admission"))
    cli.add_argument("output", type=Path)
    profile = cli.add_mutually_exclusive_group(required=True)
    profile.add_argument("--fabric", type=Path)
    profile.add_argument("--allow-isolated-rc", type=Path)
    args = cli.parse_args()
    run(args.workload, args.output, args.fabric or args.allow_isolated_rc, bool(args.allow_isolated_rc))
