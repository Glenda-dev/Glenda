"""Replay or run the real-page, two-CPU GSC1 handoff probe."""
import argparse
import json
import re
import shutil
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from ipi import run as ipi  # noqa: E402

check = ipi.check
MARKER = "GLENDA:GSC1 root=ok tls=ok fp=ok replay=denied"
RUN = (
    r"GLENDA:GSC_RUN cpu=(\d+) turn=(\d+) oid=(\d+) decision=(\d+) seq=(\d+) "
    r"tail=(\d+) start=(\d+) end=(\d+) spent=(\d+) progress=(\d+) ipi=([01])"
)
PAIR = (r"GLENDA:GSC_PAIR cpu=(\d+) start=(\d+) end=(\d+) spent=(\d+) progress=(\d+) "
        r"peer=(\d+) seq=(\d+) decision=(\d+) tail=(\d+)")
MOVE = r"GLENDA:GSC_MOVE from=(\d+) to=(\d+) ticket=(\d+) seq=(\d+) wakes=(\d+)"
GRANT = r"GLENDA:GSC_GRANT cpu=(\d+) sched=(\d+) delegated=(\d+) epoch=(\d+) dec=(\d+) event=(\d+) revoke=drained"


def parse(pattern, line):
    found = re.fullmatch(pattern, line)
    check(found is not None, "unexpected GSC1 record " + line)
    return tuple(map(int, found.groups()))


def observe(arch, log, *, archive=False, cycle=True):
    ipi.check_rootless(arch, 2, log)
    lines = log.read_text(errors="replace").splitlines()
    records = [line for line in lines if line.startswith("GLENDA:GSC")]
    check(len(records) == 20 and records[-1] == MARKER, "GSC1 trace length or final status")
    check(lines.index(MARKER) < lines.index("GLENDA:SMP") < lines.index("GLENDA:PASS"), "order")
    if not archive:
        before = "GLENDA:CPU_INFO started=0 online=1 total=2"
        after = "GLENDA:CPU_INFO started=1 online=2 total=2"
        check([s for s in lines if s.startswith("GLENDA:CPU_INFO ")] == [before, after], "CPU states")
        binding = [s for s in lines if s.startswith("GLENDA:SCHED_BIND ")]
        check(len(binding) == 1, "missing boot reservation")
        primary, quantum, available = parse(
            r"GLENDA:SCHED_BIND cpu=(\d+) bytes=8192 reference=(\d+) available=(\d+) retired=2 cleared=2",
            binding[0],
        )
        check(primary in (0, 1) and quantum > 0 and available > 0, "invalid first allowance")
        milestones = [before, binding[0], records[0], MARKER, "GLENDA:SMP", after, "GLENDA:PASS"]
        if cycle:
            rows = [s for s in lines if s.startswith("GLENDA:CPU_CYCLE ")]
            check(len(rows) == 1, "CPU cycle count")
            cpu_cycle, off, on, epoch, drained, ticks, ipis = parse(
                r"GLENDA:CPU_CYCLE cpu=(\d+) off=(\d+) on=(\d+) epoch=(\d+) drained=(\d+) "
                r"timer_ticks=(\d+) ipis=(\d+) offline_kick=denied stale=denied", rows[0])
            check(cpu_cycle == 1-primary and epoch == 4, "CPU cycle identity")
            check(min(off, on, ticks) > 0 and off != on, "control ticket or timer")
            check((drained, ipis) == (2, 2), "hardware drain or reactivation")
            milestones.insert(4, rows[0])
        offsets = [lines.index(marker) for marker in milestones]
        check(offsets == sorted(offsets), "bootstrap order")
    trace = iter(records)
    tickets, pages, grants, delegated = set(), set(), set(), set()
    last, charged, previous = {}, [0, 0], [0, 0]
    pair = [parse(PAIR, next(trace)) for _ in range(2)]
    overlap = min(r[2] for r in pair) - max(r[1] for r in pair)
    check(overlap > 0, "non-overlapping initial grants")
    for i, (who, start, end, spent, value, seen, seq, decision, tail) in enumerate(pair):
        check((who, seq, decision, tail) == (i, 5, 1, 3-i), "concurrent decision")
        check(start > 0 and end-start == spent > 0 and 0 < seen <= pair[1-i][4], "peer progress")
        last[0x12000+i], previous[i], charged[i] = value, end, spent
    for turn in range(4):
        cpu, lap = turn % 2, turn // 2
        for j in range(3):
            who, n, oid, decision, seq, tail, start, end, spent, value, ipi_flag = parse(
                RUN, next(trace)
            )
            check((who, n, ipi_flag) == (cpu, turn, int(j == 2)), "CPU or interrupt source")
            check(oid == (0x12000 + cpu if j == 1 else 0x11000), "wrong selected thread")
            expected = 5 + (3 + lap * 3 if j == 1 else turn * 8 + (3 if j == 2 else 0))
            check(seq == expected, "stale state")
            check(decision == lap * 3 + j + 2 and tail == lap * 5 + j + 4, "cursor or settlement")
            check(value > last.get(oid, 0), "register or shared counter regression")
            check(start >= previous[cpu] and end - start == spent > 0, "time or duplicated charge")
            last[oid], previous[cpu] = value, end
            charged[cpu] += spent
        if turn < 3:
            src, dst, ticket, seq, wakes = parse(MOVE, next(trace))
            check((src, dst, seq, wakes) == (cpu, 1 - cpu, 10 + 8 * turn, turn + 1), "handoff")
            check(ticket and (src, ticket) not in tickets, "duplicate or missing ticket")
            tickets.add((src, ticket))
    for i in range(2):
        if archive:
            cpu, oid, h, dec, event = parse(GRANT.replace(r" epoch=(\d+)", ""), next(trace))
        else:
            cpu, oid, h, epoch, dec, event = parse(GRANT, next(trace))
            check(epoch == (1 if cpu == primary else 2), "hardware epoch")
        check(cpu == i and min(dec, event, oid, h) > 0, "grant identity")
        check((dec | event) % 4096 == 0, "unaligned page")
        grants.add(oid)
        delegated.add(h)
        pages.update([dec, event])
    check(len(grants) == len(delegated) == 2 and len(pages) == 4, "shared grant or page")
    check(grants.isdisjoint(delegated), "root handle used as delegated authority")
    row = dict(
        arch=arch,
        cpus=2,
        executions=14,
        overlap_ns=overlap,
        timer=10,
        ipi=4,
        moves=len(tickets),
        charged_ns=charged,
        migrated_counter=last[0x11000],
        serial_sha256=ipi.digest(log),
    )
    if not archive:
        row.update(bootstrap=primary, reference_ns=quantum, available_ns=available)
        if cycle:
            row.update(cycle_cpu=cpu_cycle, control_tickets=[off, on], timer_ticks=ticks)
    return row


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--report", type=Path)
    mode.add_argument("--replay", type=Path)
    parser.add_argument("--glenda", type=Path)
    parser.add_argument("--arch", choices=ipi.PLATFORMS)
    args = parser.parse_args()
    arches = [args.arch] if args.arch else list(ipi.PLATFORMS)
    if args.report:
        args.report.mkdir(parents=True, exist_ok=False)
        with tempfile.TemporaryDirectory(prefix="gsc1-src-") as tmp:
            src = Path(tmp)
            # Reuse the IPI source selection, hooks, EFI firmware and QEMU launcher.
            ipi.install(src)
            path = src / "kernel/arch/src/smp.rs"
            text = path.read_text()
            anchor = "probe::run(0,layout);"
            check(text.count(anchor) == 1, "bootstrap probe hook")
            path.write_text(text.replace(
                anchor,
                "let primary=layout.boot.cpus().find(|c|c.flags&1!=0).unwrap();"
                "probe::run(primary.index as usize,layout);",
            ))
            shutil.copyfile(HERE / "probe.rs", src / "kernel/arch/src/smp/probe.rs")
            ipi.observe = observe
            rows = [ipi.exercise(src, arch, args.report, args.glenda) for arch in arches]
        (args.report / "results.json").write_text(json.dumps(rows, indent=2) + "\n")
    else:
        saved = json.loads((args.replay / "results.json").read_text())
        archive = all("bootstrap" not in row for row in saved)
        cycle = any("cycle_cpu" in row for row in saved)
        rows = [observe(arch, args.replay / f"{arch}.log", archive=archive, cycle=cycle)
                for arch in arches]
        if not cycle:
            print("Historical report without CPU retirement and restart checks")
        check(saved == rows, "changed logs or report")
        if archive:
            print("Historical report without first-subject gateway checks")
    print("GSC1 scheduling and migration passed", *arches)


if __name__ == "__main__":
    main()
