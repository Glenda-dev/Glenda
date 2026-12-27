#!/usr/bin/env python3
"""Verify refusal of mixed and incomplete Go membership evidence using real consoles."""
import argparse
import json
from pathlib import Path
import shutil
from tempfile import TemporaryDirectory

from go_report import summarize


def negative(folders):
    # Fail before mutating if the real trial is already incomplete.
    summarize(folders)
    with TemporaryDirectory() as temp:
        clone = Path(temp) / "node"
        shutil.copytree(folders[0], clone)
        trial = [clone, *folders[1:]]
        manifest = clone / "membership.json"
        original = manifest.read_bytes()
        other = json.loads((folders[1] / "membership.json").read_bytes())
        checks = 0

        def reject(inputs):
            nonlocal checks
            try:
                summarize(inputs)
            except ValueError:
                checks += 1
            else:
                raise AssertionError("accepted altered Go membership evidence")

        reject(trial[:-1])
        reject(trial + trial[:1])
        for keys, value in [
            (("cpus_per_vm",), 1),
            (("build", "launcher"), "f" * 64),
            (("build", "revision"), "invalid"),
            (("build", "init", "aarch64"), "0" * 64),
            (("esp", "fresh", "2"), other["esp"]["recovered"]["3"]),
            (("go_smp", "recovered", "1", "overlap"), 0),
            (("go_smp", "fresh", "3", "a", 0), 999),
            (("boots", 1, "1", "version"), 1),
        ]:
            row = data = json.loads(original)
            for k in keys[:-1]:
                row = row[k]
            row[keys[-1]] = value
            manifest.write_text(json.dumps(data))
            reject(trial)
        manifest.write_bytes(original)
        for phase in ("fresh", "recovered"):
            for node in range(1, 4):
                path = clone / f"{phase}-{node}.log"
                raw = path.read_bytes()
                path.write_bytes(raw.replace(b"GLENDA:NODE_SMP ", b"MISSING ", 1))
                reject(trial)
                path.write_bytes(raw)
        summarize(trial)
        print("rejected", checks, "incomplete or altered reports")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("folders", nargs=4, type=Path)
    negative(parser.parse_args().folders)
