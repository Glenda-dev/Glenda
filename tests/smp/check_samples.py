#!/usr/bin/env python3
"""Exercise semantic replay rejection without modifying any source report."""

import argparse
import json
from pathlib import Path
import re
import sys
import tempfile

sys.dont_write_bytecode = True
import bench  # noqa: E402
import cpu_sync  # noqa: E402


def changes(text, sync, trace, mode, cpus):
    yield text.replace(f"GLENDA:CPU_RETIRED count={cpus}", "GLENDA:CPU_RETIRED count=0")
    yield text.replace("a=1003 b=0x1 c=0x0", "a=1003 b=0x1 c=0x1")
    yield text.replace("GLENDA:ENVIRONMENT_REAPED", "")
    yield text + "\nGLENDA:FAIL\n"
    yield re.sub(r"calls=\d+", "calls=1" if trace or mode.startswith("off") else "calls=0",
                 text)
    if sync:
        yield text.replace("bounds ok", "")
        yield text.replace("tsync ok", "tsync ok\ntsync ok")
        yield re.sub(r"sync ok CPUs [0-9a-f]{8}", "sync ok CPUs 80000000", text)
        if trace:
            yield text.replace("d=0xfffffffffffffff2", "d=0x0")
    else:
        yield text.replace("SMP_DONE 8 8 22528", "SMP_DONE 8 8 22527")
        yield text.replace("SMP_CLOCK 16 128 8", "SMP_CLOCK 0 128 8")
        yield text.replace("SMP_ROW 4 0 ", "SMP_ROW 4 1 ")
        yield re.sub(r"SMP_ROW 4 1 .*", "", text)
        yield re.sub(r"(SMP_ROW 0 1 \d+ \d+ )\d+", r"\g<1>0", text)
        yield re.sub(r"(SMP_ROW 0 2 (?:\d+ ){6})\d+", r"\g<1>1", text)
        yield re.sub(r"(SMP_ROW 3 1 (?:\d+ ){7})\d+", r"\g<1>129", text)
        yield re.sub(r"(SMP_ROW 6 0 (?:\d+ ){11})\d+", r"\g<1>18446744073709551615", text)
        if "GLENDA:CPU_MODE " in text:
            yield re.sub(r"GLENDA:CPU_MODE local=\d+", "GLENDA:CPU_MODE local=9", text)
            yield re.sub(r" high=\d+", " high=3", text)
        if "GLENDA:CPU_SERVICE " in text:
            yield re.sub(r" posted=\d+", " posted=18446744073709551615", text)
            yield re.sub(r" remote=\d+", " remote=18446744073709551615", text)
            yield re.sub(r" hits=\d+", " hits=18446744073709551615", text)
            yield re.sub(r" poll_us=\d+", " poll_us=99", text)
            yield re.sub(r"GLENDA:CPU_COMPLETIONS cpu=0 .*", "", text)
        if "GLENDA:CPU_WAKE " in text:
            yield re.sub(r" mode=\d+ direct=", " mode=9 direct=", text)
            yield re.sub(r" notified=\d+", " notified=18446744073709551615", text)
            yield re.sub(r"GLENDA:CPU_WAKE cpu=0 .*", "", text)
        if "GLENDA:CPU_REFILL " in text:
            yield re.sub(r"GLENDA:CPU_REFILL limit=\d+", "GLENDA:CPU_REFILL limit=9", text)
            yield re.sub(r" accepted=\d+ peak=", " accepted=18446744073709551615 peak=", text)
            yield re.sub(r" peak=\d+", " peak=999", text)
        if "GLENDA:CPU_ACCOUNT " in text:
            yield re.sub(r" switches=\d+", " switches=18446744073709551615", text)
            yield re.sub(r" sleep_ticks=\d+", " sleep_ticks=18446744073709551615", text)
            yield re.sub(r" work=\d+ preferred=", " work=9 preferred=", text)
            yield re.sub(r" preferred=\d+", " preferred=18446744073709551615", text)
            yield re.sub(r"GLENDA:CPU_ACCOUNT cpu=0 .*", "", text)
            yield re.sub(r"GLENDA:CPU_ORDER cpu=0 .*", "", text)
        if "GLENDA:CPU_INTEREST " in text:
            yield re.sub(r" enabled=\d+ empty=", " enabled=2 empty=", text)
            yield re.sub(r" empty=\d+ possible=", " empty=18446744073709551615 possible=", text)
            yield re.sub(r" possible=\d+", " possible=18446744073709551615", text)
            if mode in ("negative2", "ordinary2"):
                yield re.sub(r"GLENDA:CPU_INTEREST cpu=0 .*", "", text)
        if "GLENDA:CPU_BOUND " in text:
            yield re.sub(r" checked=\d+", " checked=2", text)
            yield re.sub(r" turn_ns=\d+", " turn_ns=18446744073709551615", text)
            yield re.sub(r" local_ns=\d+", " local_ns=18446744073709551615", text)
            yield re.sub(r"GLENDA:CPU_BOUND cpu=0 .*", "", text)
        if "GLENDA:CPU_AUDIT " in text:
            yield re.sub(r" service=\d+ permits=", " service=0 permits=", text)
            yield re.sub(r" permits=\d+", " permits=18446744073709551615", text)
            yield re.sub(r" lookups=\d+", " lookups=18446744073709551615", text)
            yield re.sub(r" active=0", " active=1", text)
            yield re.sub(r"GLENDA:CPU_AUDIT cpu=0 .*", "", text)
        if "GLENDA:CPU_NOTIFY " in text:
            yield re.sub(r" tickless=\d+", " tickless=2", text)
            yield re.sub(r" sent=\d+", " sent=18446744073709551615", text)
            yield re.sub(r"GLENDA:CPU_NOTIFY cpu=0 .*", "", text)


def verify(directory):
    meta = json.loads((directory / "inputs.json").read_text())
    sync = "modes" not in meta
    expected = json.loads((directory / "summary.json").read_text())
    actual = (cpu_sync if sync else bench).report(directory)
    if actual != expected:
        raise RuntimeError("source report mismatch")
    jobs = [(0, meta["cpus"], name) for name in cpu_sync.MODES] if sync else bench.plan(meta)
    count = 0
    with tempfile.TemporaryDirectory() as td:
        fake = Path(td) / "trial.log"
        for r, cpus, mode in jobs:
            log = directory / (f"{mode}.log" if sync else f"round-{r}-{cpus}-{mode}.log")
            original = log.read_text(errors="replace")
            for bad in changes(original, sync, mode == "trace", mode, cpus):
                if bad == original:
                    raise RuntimeError(f"mutation not applied to {log.name}")
                fake.write_text(bad)
                try:
                    if sync:
                        cpu_sync.inspect(fake, meta["arch"], cpus, mode == "trace")
                    else:
                        bench.inspect(fake, meta["arch"], cpus, mode, meta["legacy"],
                                      "GLENDA:CPU_WAKE " in original,
                                      "GLENDA:CPU_NOTIFY " in original,
                                      meta.get("checked"),
                                      token_only=meta.get("handoff") == "token-only")
                except RuntimeError:
                    count += 1
                    continue
                raise RuntimeError(f"bad input accepted for {log.name} after {count} checks")
    print(directory.name, count, "invalid logs rejected")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directories", type=Path, nargs="+")
    for path in parser.parse_args().directories:
        verify(path)
