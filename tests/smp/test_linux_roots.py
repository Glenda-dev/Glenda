"""Delete individual records from private copies of a replayed Linux run."""
import argparse
import json
from pathlib import Path
import tempfile
import unittest

import linux_roots as roots


class Jobs(unittest.TestCase):
    def test_matrix(self):
        meta = dict(arches=list(roots.LABEL), distros=list(roots.ROOTS), source=roots.digest(roots.SOURCE),
                    options=roots.OPTIONS, rounds=1)
        self.assertEqual(len(list(roots.jobs(meta))), 8)
        self.assertNotIn("glenda.blk", roots.OPTIONS)
        with self.assertRaises(RuntimeError):
            list(roots.jobs(dict(meta, glibc=True)))
        meta.update(glibc=True, distros=["debian"])
        self.assertEqual(len(list(roots.jobs(meta))), 4)
        for bad in (dict(options=roots.OPTIONS+" glenda.blk.runtime=auto"),
                    dict(arches=["x86_64"]*2), dict(rounds=True), dict(rounds=0), dict(source="")):
            with self.assertRaises(RuntimeError):
                list(roots.jobs(dict(meta, **bad)))


def mutations(out):
    replay = roots.replay(out)
    roots.check(replay == (out/"summary.json").read_text(), "changed evidence")
    meta = json.loads(replay)["inputs"]
    count = 0
    with tempfile.TemporaryDirectory() as tmp:
        here = Path(tmp)
        for arch, distro, stem in roots.jobs(meta):
            item = meta["platforms"][arch]
            lines = (out/(stem+".log")).read_bytes().splitlines(keepends=True)
            check = here/(stem+".fsck")
            check.write_bytes((out/check.name).read_bytes())
            keys = ["SMP_THREADS ", "GLENDA:CPU_OVERLAP ", "GLENDA:CPU_SPAN ", "GLENDA:CPU_DRAIN ",
                    "GLENDA:CPU_WORK ", "GLENDA:CPU_RETIRED ", "GLENDA:TRACE t=1 a=1003 ", "GLENDA:IO_POLICY ",
                    "GLENDA:IO_OWNER ", "GLENDA:IO_RECEIPT ", "GLENDA:IO_RETIRED ", "GLENDA:IO_CPU ",
                    "GLENDA:FLUSH ", "GLENDA:SYNC_STATS ", "GLENDA:ENVIRONMENT_REAPED"]
            if meta.get("glibc"):
                keys.append("SMP_GLIBC ")
            for key in keys:
                i = next(i for i, line in enumerate(lines) if line.startswith(key.encode()))
                (here/(stem+".log")).write_bytes(b"".join(lines[:i]+lines[i+1:]))
                try:
                    roots.inspect(here, arch, distro, stem, item[distro]["size"], item.get("glibc"))
                except (ValueError, RuntimeError):
                    count += 1
                    continue
                raise AssertionError((stem, key))
    print(f"Rejected {count} deletions")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--replay", type=Path)
    args = p.parse_args()
    if args.replay:
        mutations(args.replay)
    else:
        unittest.main()
