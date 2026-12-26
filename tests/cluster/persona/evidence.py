"""Replay a three-node report, rejecting damaged Linux scheduling evidence."""

import argparse
import json
from pathlib import Path
import re
from types import SimpleNamespace

from control import verify


class Snapshot:
    def __init__(self, report, phase, cache):
        info = json.loads((report / "membership.json").read_text())
        self.opts = SimpleNamespace(
            arch=info["arch"],
            workload=info["workload"],
            web_root=cache,
            linux_sendfile=info["persona"].get("configured_sendfile", False),
        )
        if self.opts.workload == "linux-nginx" and not cache:
            raise RuntimeError("--cache required to recheck packages")
        self.logs = {n: (report / f"{phase}-{n}.log").read_bytes() for n in (1, 2, 3)}

    def check(self, n):
        return self.logs[n]

    def damage(self, n, pattern, replacement):
        old = self.logs[n]
        altered, count = re.subn(pattern, replacement, old, count=1)
        if count != 1 or altered == old:
            raise RuntimeError(f"test missing input {pattern}")
        self.logs[n] = altered
        try:
            verify(self)
        except RuntimeError:
            return
        finally:
            self.logs[n] = old
        raise RuntimeError(f"accepted corrupted input {pattern}")


def audit(report, phase, cache=None):
    expected = json.loads((report / "membership.json").read_text())["persona"]
    snapshot = Snapshot(report, phase, cache)
    result = verify(snapshot)
    if result != expected:
        raise RuntimeError("summary does not match console")
    if snapshot.opts.workload == "linux-nginx":
        for node, pattern, replacement in [
            (1, b"WEB PASS bytes=", b"WEB FAIL bytes="),
            (1, b"WEB PASS graceful", b"WEB FAIL graceful"),
            (1, b"epoll", b"poll"),
            (1, b"LINUX bound peer=2", b"LINUX bound peer=3"),
            (2, rb"executor epoch=\d+", b"executor epoch=0"),
            (2, rb"syscall tid=\d+", b"syscall tid=1"),
            (2, b"seq=2 nr=", b"seq=1 nr="),
            (2, b"cohort validated", b"cohort invalid"),
            (1, rb"while pending tid=\d+", b"while pending tid=1"),
            (1, b"LINUX retired node=1", b"LINUX not retired"),
            (3, b"GLENDA:NODE", b"GLENDA:LINUX"),
        ]:
            snapshot.damage(node, pattern, replacement)
        return result
    for node, pattern, replacement in [
        (1, b"REMOTE PASS", b"REMOTE FAIL"),
        (1, b"LINUX bound peer=2", b"LINUX bound peer=3"),
        (2, rb"executor epoch=\d+", b"executor epoch=0"),
        (2, rb"syscall tid=\d+", b"syscall tid=1"),
        (2, b"seq=2 nr=", b"seq=1 nr="),
        (2, rb"seq=4 nr=\d+", b"seq=4 nr=0"),
        (2, rb"nr=(93|60)\b", b"nr=0"),
        (1, b"shared file retired", b"shared file retained"),
        (2, b"shared file retired", b"shared file retained"),
        (3, b"GLENDA:NODE", b"GLENDA:LINUX"),
    ]:
        snapshot.damage(node, pattern, replacement)
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path)
    parser.add_argument("--phase", choices=("fresh", "recovered"), default="fresh")
    parser.add_argument("--cache", type=Path)
    args = parser.parse_args()
    print(json.dumps(audit(args.report, args.phase, args.cache), indent=2))
