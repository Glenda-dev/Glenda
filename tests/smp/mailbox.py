#!/usr/bin/env python3
"""Build the production mailbox and IO offer protocol in an offline host fixture."""
import argparse
from pathlib import Path
import subprocess as sp
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
PAR = ROOT / "kernel/arch/src/resident/parallel"


def extract(s, begin, end):
    return s[s.index(begin):s.index(end, s.index(begin))]


def run(out, rounds, negative):
    src = out / "src"
    src.mkdir()
    # Resolve the host dependencies from the same lockfile as the kernel.
    (out / "Cargo.lock").write_bytes((ROOT / "Cargo.lock").read_bytes())
    dependencies = (ROOT / "kernel/arch/Cargo.toml").read_text().splitlines()
    deps = [s for s in dependencies if s.startswith(("heapless =", "spin ="))]
    if len(deps) != 2:
        raise ValueError("scheduler dependencies changed")
    (out / "Cargo.toml").write_text(
        '[package]\nname="mailbox-test"\nversion="0.0.0"\nedition="2024"\n[dependencies]\n'
        + "\n".join(deps) + "\n")
    for name in ("capacity.rs", "idle.rs", "io.rs"):
        (src / name).write_text((PAR / name).read_text())
    (src / "commit.rs").write_text((PAR.parent / "barrier/commit.rs").read_text())
    (src / "permit.rs").write_text((PAR.parents[1] / "smp/permit.rs").read_text())
    stats = (PAR / "stats.rs").read_text()
    (src / "stats.rs").write_text(stats[:stats.index("#[derive(Clone, Copy)]")])
    parent = PAR.with_suffix(".rs").read_text()
    dispatch = (PAR / "dispatch.rs").read_text()
    (src / "lane.rs").write_text(
        extract(parent, "// Separate cache lines", "pub(crate) fn published") +
        extract(parent, "fn finish(", "fn run(") +
        "impl Policy {\n" + extract(dispatch, "    fn enqueue(", "    fn issue(") + "}\n")
    mailbox = (PAR / "mailbox.rs").read_text()
    (src / "mailbox.rs").write_text(mailbox)
    (src / "main.rs").write_text((HERE / "mailbox.rs").read_text())
    build = ["cargo", "build", "--offline", "--quiet", "--target-dir", out / "target"]
    sp.run(build, cwd=out, check=True)
    sp.run(["cargo", "test", *build[2:]], cwd=out, check=True)
    binary = out / "target/debug/mailbox-test"
    for _ in range(rounds):
        for case in ("offer", "join", "finish", "rotate", "single", "depth1",
                     "depth2", "workfirst", "unmerged"):
            sp.run([binary, case], timeout=20, check=True)
        sp.run([binary, "join", "late"], timeout=20, check=True)
        for case in ("single", "join"):
            for result in ("full", "short", "failed", "range"):
                sp.run([binary, case, result], timeout=20, check=True)

    if negative:
        # Reintroduce the premature unlock only in the disposable host copy.
        marker = "if !loan {"
        if mailbox.count(marker) != 1:
            raise ValueError("recheck the skipped service branch")
        (src / "mailbox.rs").write_text(mailbox.replace(marker, "if loan {continue;} " + marker))
        sp.run(build, cwd=out, check=True)
        failed = sp.run([binary, "offer"], capture_output=True, text=True, timeout=10)
        expected = ("stalled: stage=2 parked=[true, true, true] pending=[0, 0, 1] "
                    "lock=false flush_done=true")
        if failed.returncode != 3 or failed.stderr.strip() != expected:
            raise RuntimeError(f"lost handoff was not reproduced: {failed}")
        print("lost handoff reproduced", failed.stderr.strip())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--negative", action="store_true", help="also reproduce the lost handoff")
    parser.add_argument("--rounds", type=int, default=1)
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error("positive rounds required")
    with tempfile.TemporaryDirectory() as temp:
        run(Path(temp), args.rounds, args.negative)
