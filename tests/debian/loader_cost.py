"""Compare a fixed four-worker workload. See loader_cost.md for the paired run."""
import argparse
import json
import re
from pathlib import Path

import check as c
import cpu_affinity

MODES = ("fork", "true", "ram", "full", "many", "tcp")
CASES = {"mixed": (MODES, 5), "full": (("full",), 24), "fork": (("fork",), 24)}


def source(case):
    # Keep one copy of the worker protocol. Only the mode list and the
    # number of rounds change between the mixed and steady runs.
    guest = Path(__file__).with_name("loader_guest.py").read_bytes()
    modes, rounds = CASES[case]
    default = b'modes = ["fork","true","ram","full","many","tcp"]\nfor seq in range(5):'
    c.require(guest.count(default) == 1, "unexpected worker source")
    selected = json.dumps(modes, separators=(",", ":"))
    return guest.replace(default, f"modes = {selected}\nfor seq in range({rounds}):".encode())


def steps(n):
    return [("tail", f"python3 -B /opt/smp.py {n}", "TAIL-PASS", 0),
            ("sync", "sync", None, 0)]


def parse(text, case):
    modes, rounds = CASES[case]
    lines = text.splitlines()
    c.require(len(lines) == rounds * len(modes) + 1 and lines[-1] == "TAIL-PASS",
              "missing or repeated output")
    out = {key: [] for key in modes}
    for seq in range(rounds):
        for i, mode in enumerate(modes if seq % 2 == 0 else modes[::-1]):
            match = re.fullmatch(f"TAIL {seq} {mode}" + r" (\d+)" * 5,
                                 lines[seq * len(modes) + i])
            c.require(match, "wrong order or sample count")
            values = list(map(int, match.groups()))
            c.require(0 < values[1] <= values[4] <= values[0] < 300_000_000_000 and
                      values[1:] == sorted(values[1:]), "invalid timestamp")
            if mode == "tcp":
                c.require(values[1] >= 2_000_000, "timer fired early")
            out[mode].append(values)
    return out


def observe(folder, n, case):
    raw = (folder / "serial.log").read_bytes()
    text, rc = c.command_interval(c.read(folder / "input.json"), raw, c.wrapped(steps(n)[0][1]))
    serial = c.clean(raw)
    drains = [line for line in serial.splitlines() if line.startswith(b"GLENDA:CPU_DRAIN")]
    c.require(len(drains) == n, "missing CPU completion data")
    for cpu, line in enumerate(drains):
        c.require(re.fullmatch(rb"GLENDA:CPU_DRAIN cpu=%d issued=(\d+) posted=\1 received=\1 discarded=0" % cpu, line),
                  "completion mismatch")
    return parse(c.result(text[:rc.start()], None), case)


def run(args):
    cpu_affinity.run(args, probe=source(args.case), plan=steps,
                     observe=lambda folder, n: observe(folder, n, args.case))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=c.ARCH)
    parser.add_argument("--cpus", choices=(1, 2, 4, 8), type=int, default=4)
    parser.add_argument("--case", choices=CASES, default="mixed")
    for option in ("disk", "image", "output"):
        parser.add_argument("--" + option, type=Path, required=True)
    parser.add_argument("--replay", action="store_true")
    run(parser.parse_args())
