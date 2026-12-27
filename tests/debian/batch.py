"""Fixed-work Debian process and network smoke test."""
import argparse
import re
from pathlib import Path
import cpu_affinity as a
import check as c


def steps(n):
    return [("batch", f"python3 -B /opt/smp.py {n}", "BATCH-PASS", 0),
            ("sync", "sync", None, 0)]


def parse(text, serial, n):
    lines = text.splitlines()
    c.require(len(lines) == 5 and lines[-1] == "BATCH-PASS", "incomplete workload")
    batches = []
    for i, line in enumerate(lines[:-1]):
        values = re.fullmatch(rf"BATCH {i}" + r" ([0-9]+)" * 6, line)
        c.require(values, "malformed batch")
        network, database, *timers = map(int, values.groups())
        c.require(2_000_000 <= min(timers) <= max(timers) <= network and database > 0
                  and sorted(timers) == timers and network + database < 300_000_000_000,
                  "invalid guest time or early timer")
        batches.append(dict(tcp_file_ns=network, sqlite_ns=database, timer_ns=timers))
    drain, width = [], []
    for line in serial.splitlines():
        if line.startswith(b"GLENDA:CPU_DRAIN"):
            match = re.fullmatch(rb"GLENDA:CPU_DRAIN cpu=(\d+) issued=(\d+) posted=(\d+) received=(\d+) discarded=(\d+)", line)
            c.require(match, "broken completion record")
            cpu, issued, posted, received, discarded = map(int, match.groups())
            c.require(cpu == len(drain) and issued == posted == received and discarded == 0,
                      "unbalanced completions")
            drain.append(received)
        if line.startswith(b"GLENDA:CPU_OVERLAP"):
            match = re.fullmatch(rb"GLENDA:CPU_OVERLAP width=(\d+)", line)
            c.require(match, "broken overlap record")
            width.append(int(match[1]))
    c.require(len(drain) == n and sum(drain) > 0 and len(width) == 1 and 1 <= width[0] <= n,
              "incomplete CPU records")
    measured = batches[1:]
    total = sum(row["tcp_file_ns"] + row["sqlite_ns"] for row in measured)
    return dict(warmup=batches[0], samples=measured, total_ns=total,
                batches_per_second=round(3_000_000_000 / total, 3),
                boot_overlap=width[0], boot_received=drain)


def observe(folder, n):
    raw = (folder / "serial.log").read_bytes()
    text, rc = c.command_interval(c.read(folder / "input.json"), raw, c.wrapped(steps(n)[0][1]))
    return parse(c.result(text[:rc.start()], None), c.clean(raw), n)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch", choices=c.ARCH)
    parser.add_argument("--cpus", choices=(1, 2, 4, 8), type=int, default=4)
    for option in ("disk", "image", "output"):
        parser.add_argument("--" + option, type=Path, required=True)
    parser.add_argument("--replay", action="store_true")
    a.run(parser.parse_args(), probe=Path(__file__).with_name("batch_guest.py").read_bytes(),
          plan=steps, observe=observe)
