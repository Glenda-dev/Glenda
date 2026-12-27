#!/usr/bin/env python3
"""Run or replay the automatic runtime block policy with the two-sync probe."""
import argparse
import json
import os
from pathlib import Path
import re
import shutil
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from plic_runtime import BASE, build, check, devices, digest, firmware, kernel_args  # noqa: E402
from runtime_platform import LABEL  # noqa: E402

PCI = ("x86_64", "loongarch64")
SOURCE = Path(__file__).with_name("plic_runtime.c")


# The kernel offers evacuation after 64 policy turns and at least one
# execution on the target. Touch it before restoring the full affinity.
CYCLE = """#define _GNU_SOURCE
#include <sys/syscall.h>
#include <sched.h>
#define main storage_probe
""" + SOURCE.read_text() + """
#undef main
int main(void) {
    unsigned long target = 1, all = 15, mask = 0;
    unsigned cpu = ~0U;
    if (syscall(SYS_sched_setaffinity, 0, sizeof target, &target) ||
        syscall(SYS_getcpu, &cpu, NULL, NULL) || cpu != 0 ||
        syscall(SYS_sched_setaffinity, 0, sizeof all, &all)) return 10;
    for (unsigned i = 0; i < 128; ++i) {
        if (sched_yield() || syscall(SYS_sched_getaffinity, 0, sizeof mask, &mask) != sizeof mask ||
            (mask != all && mask != (all ^ target))) return 11;
    }
    return mask == all ? storage_probe() : 12;
}
"""


def cases(arch, implicit=False):
    common = ("one", "four", "offline", "cycle", "commit-off", "poll")
    if implicit:
        common += ("async",)
    if arch in PCI:
        common += ("fallback", "no-vectors") if implicit else ("fallback",)
    return common


def plan(arch, case, implicit=False):
    check(arch in LABEL and case in cases(arch, implicit), "unknown boot")
    count = 1 if case == "one" else 4
    request = case if case in ("poll", "async") else "auto"
    mode = ("poll" if case in ("poll", "fallback", "no-vectors") else
            "local" if case in ("one", "cycle") else "async")
    extra = {"offline": " glenda.cpu.offline=0", "commit-off": " glenda.blk.commit=off",
             "cycle": " glenda.cpu.cycle=0 glenda.cpu.cycle_turns=1"}
    options = "init=/ioprobe glenda.log=audit glenda.blk.batch=8"
    if arch not in PCI:
        options += " glenda.blk.irq=1"
    if not implicit or request != "auto":
        options += f" glenda.blk.runtime={request}"
    options += extra.get(case, "")
    return dict(count=count, request=request, mode=mode, options=options,
                image="default" if case in ("fallback", "no-vectors") else "image")


def records(lines, key, pattern):
    prefix = "GLENDA:" + key
    rows = []
    for i, line in enumerate(lines):
        if line == prefix or line.startswith(prefix+" "):
            match = re.fullmatch(prefix+" "+pattern, line)
            check(match, "malformed "+key)
            rows.append((i, *map(int, match.groups())))
    return rows


def cycle(lines, case, mark):
    events = [s for s in lines if s.startswith("GLENDA:CYCLE_")]
    park = records(lines, "CPU_PARK", "cpu=0 sent=1 consumed=1 waits=1 cancelled=0")
    control = records(lines, "CONTROL_WAKE", "cpu=0 sent=2 consumed=2 waits=2 cancelled=0")
    check(len(park) == int(case == "offline") and (not park or park[0][0] < mark)
          and len(control) == int(case == "cycle"), "wrong CPU control")
    if case != "cycle":
        check(not events, "unexpected CPU cycle")
        return
    begin, = records(lines, "DRAIN_BEGIN", r"cpu=0 issued=\d+ running=[01] queued=\d+")
    drain, = records(lines, "DRAIN_END", r"cpu=0 returned=\d+ skipped=\d+ interrupted=\d+ full=\d+")
    close, = records(lines, "CYCLE_CLOSE", r"cpu=0 entries=(\d+) remaining=3")
    opened, = records(lines, "CYCLE_OPEN", r"cpu=0 turns=1 timer_ticks=(\d+)")
    end, = records(lines, "CYCLE_END", r"cpu=0 entries=(\d+) turns=1 closing=0 timer_ticks=(\d+)")
    check(begin[0] < drain[0] < close[0], "incomplete CPU evacuation")
    check(len(events) == 3 and close[0] < opened[0] < control[0][0] < end[0] < mark and 0 < close[1] <= end[1]
          and opened[1] == end[2] > 0, "incomplete CPU restart")
    return close[0], opened[0]


def continuations(lines, stages, mark):
    pending = records(lines, "IO_PENDING", r"id=(\d+) slot=1 tid=1 generation=(\d+)")
    resume = records(lines, "IO_RESUME", r"id=(\d+) slot=1 tid=1 turns=\d+ leases=\d+ peers=\d+ "
                     r"overlap=\d+ cancel=0 status=(\d+)")
    chain = []
    for key, pattern in (("IO_JOURNAL", r"id=(\d+) phase=(\d+)"),
                         ("IO_COMMIT_WRITE", r"id=(\d+) phase=([235]) offset=(\d+)"),
                         ("IO_WRITEBACK", r"id=(\d+) offset=(\d+) bytes=(\d+)")):
        chain.extend((i, ident, key, fields) for i, ident, *fields in records(lines, key, pattern))
    chain.sort()
    ids = [p[1] for p in pending]
    check(len(chain) == len(stages) and ids == sorted(set(ids)) == [c[1] for c in chain]
          == [r[1] for r in resume], "missing or repeated continuation")
    for i, ((key, fields, transfer), stage, p, r) in enumerate(zip(stages, chain, pending, resume)):
        following = 0 if fields == [5] and key == "IO_JOURNAL" else ids[i+1]
        check(stage[2:] == (key, fields) and p[1] > 0 and p[2] == pending[0][2] > 0
              and stage[0] < p[0] < transfer < r[0] < mark and r[2] == following,
              "broken checkpoint chain")
        if following:
            check(transfer < chain[i+1][0] < pending[i+1][0] < r[0] < stages[i+1][2],
                  "premature resume")
    return len(chain)


def transfers(events, commits, flush, mode, writes):
    stages = []
    for i, (commit, _, blocks) in enumerate(commits):
        part = [e for e in events if (flush[0][0] if i else 0) < e[0] < flush[i][0]]
        before = [e for e in part if e[0] < commit]
        after = [e for e in part if e[0] > commit]
        check([e[3] for e in before] == [4]+[5]*(1-i)+[5, 6]*3
              and [e[3] for e in after[-3:]] == [6, 5, 6]
              and after[:-3] and all(e[3] == 5 for e in after[:-3])
              and sum(e[5] for e in after[:-3]) == blocks*4096, "invalid transaction")
        journal = before[-4][4]
        check(before[0][4:6] == (0, 4096) and (i or before[1][4:6] == (0, 4096))
              and before[-4][4:6] == after[-2][4:6] == (journal, 4096) and journal > 0
              and before[-6][4:6] == (journal+4096, (blocks+2)*4096)
              and before[-2][4:6] == (journal+before[-6][5], 4096)
              and events[-2][4:6] == (0, 4096), "journal geometry")
        if mode == "async":
            phases = [e for e in part if e[3] == 6]
            for phase, barrier in enumerate(phases, 1):
                if writes and phase in (2, 3, 5):
                    page = part[part.index(barrier)-1]
                    stages.append(("IO_COMMIT_WRITE", [phase, page[4]], page[0]))
                elif writes and phase == 4:
                    stages.extend(("IO_WRITEBACK", [e[4], e[5]], e[0]) for e in after[:-3])
                stages.append(("IO_JOURNAL", [phase], barrier[0]))
    return stages


def inspect(lines, arch, case, size, *, bdf="0x20", implicit=False):
    p = plan(arch, case, implicit)
    count, mode = p["count"], p["mode"]
    on = set(range(count)) - ({0} if case == "offline" else set())
    enabled = int(case in ("four", "offline"))

    def one(prefix, expected):
        indices = [i for i, s in enumerate(lines) if s.startswith(prefix)]
        check(len(indices) == 1 and lines[indices[0]] == expected, "wrong "+prefix)
        return indices[0]

    device = one("GLENDA:ROOT_DEVICE", f"GLENDA:ROOT_DEVICE bytes={size}")
    if case == "async":
        check(not any(s.startswith("GLENDA:IO_POLICY") for s in lines), "unexpected automatic policy")
        admission = device
    else:
        admission = one("GLENDA:IO_POLICY", f"GLENDA:IO_POLICY request={p['request']} mode={mode} cpus={len(on)} "
                        f"journal={enabled} writeback={enabled} refill={enabled}")
        check(admission < device, "late policy selection")
    fallback = records(lines, "IO_FALLBACK", "reason=context tickets=0 mode=poll")
    check(len(fallback) == int(p["image"] == "default") and
          (not fallback or admission < fallback[0][0] < device), "wrong fallback")
    check(not any(s.startswith(("GLENDA:FAIL", "GLENDA:FAULT", "GLENDA:BLOCK_ERROR", "GLENDA:STOP_FAILED",
                                "GLENDA:IO_ERROR", "GLENDA:IO_REJECTED", "GLENDA:IO_CANCEL_ERROR"))
                  for s in lines), "guest failure")
    root, = records(lines, "ROOT_READ", rf"bytes={size} ticks=\d+ hz=\d+ chains=(\d+) kicks=(\d+) batch=8")
    check(root[1] * (4 << 20) == size and root[1] == 8*root[2], "incomplete preload")
    irq = records(lines, "ROOT_IRQ", rf"{LABEL[arch]}=\d+ irq=\d+ batches=(\d+) vectors=(\d+) "
                  r"(?:seq=\d+ )?waits=\d+ retired=1")
    journal = one("GLENDA:JOURNAL ", "GLENDA:JOURNAL status=0")
    check(len(irq) == int(arch not in PCI) and (not irq or
          (root[0] < irq[0][0] < journal and irq[0][2] >= irq[0][1] == root[2])), "boot IRQ")
    mount = one("GLENDA:MOUNT ", "GLENDA:MOUNT root=2")
    commits = records(lines, "COMMIT", r"seq=(\d+) blocks=(\d+)")
    flush = records(lines, "FLUSH", "status=0")
    probe = one("TEST_IO_", "TEST_IO_RELOADED")
    mark = one("GLENDA:CPU_RETIRED", f"GLENDA:CPU_RETIRED count={len(on)}")
    work = records(lines, "CPU_WORK", r"cpu=(\d+) entries=\d+ calls=\d+ services=\d+ dispatch=\d+ timers=\d+")
    check(sorted(r[1] for r in work) == sorted(on), "wrong active CPUs")
    interval = cycle(lines, case, mark)
    sync, = records(lines, "SYNC_STATS", r"count=3 barriers=11 total_ns=\d+ read_ns=\d+ write_ns=\d+ flush_ns=\d+")
    done = one("GLENDA:ENVIRONMENT_REAPED", "GLENDA:ENVIRONMENT_REAPED")
    check(len(commits) == 2 and len(flush) == 3 and commits[0][1]+1 == commits[1][1]
          and min(c[2] for c in commits) > 0 and device < root[0] < journal < mount
          < commits[0][0] < flush[0][0] < commits[1][0] < flush[1][0] < probe < mark < flush[2][0]
          < sync[0] < done, "two-sync lifecycle")
    check(not interval or interval[1] < commits[0][0], "cycle not complete before commit")
    exits = records(lines, "TRACE t=1 a=1003", r"b=0x1 c=0x0 d=0x[0-9a-f]+")
    check(len(exits) == 1 and probe < exits[0][0] < mark, "missing successful application exit")
    row = dict(case=case, boot=p, active=sorted(on), preload_irqs=sum(i[2] for i in irq))
    if arch in PCI:
        power = "0x604 sleep_pa=0x0" if arch == "x86_64" else "0x0 sleep_pa=0x100e001c"
        check(len(records(lines, "POWER", "pm1a="+power+r" sleep_va=0x[0-9a-f]+")) == 1
              and len(records(lines, "RESOURCE instance=1", rf"virtio=2 transport=2 bdf={re.escape(bdf)} irq=0 .*")) == 1,
              "wrong PCI platform")
    if mode == "poll":
        check(sum(s.startswith("GLENDA:IO_") for s in lines) == 1+len(fallback)
              and not any(s.startswith(("GLENDA:MSIX_LANE", "GLENDA:EXTIOI_LANE")) for s in lines),
              "runtime IRQ in polling mode")
        return dict(**row, tickets=0)
    owners = records(lines, "IO_OWNER", r"ticket=(\d+) origin=(\d+) executor=(\d+) target=(\d+)")
    check(not any(s.startswith(("GLENDA:IO_STORED", "GLENDA:IO_GATE")) for s in lines), "unexpected second client")
    events = records(lines, "IO_RECEIPT", r"ticket=(\d+) cpu=(\d+) op=([456]) offset=(\d+) bytes=(\d+) "
                     r"vectors=(\d+) waits=(\d+)")
    cpus = records(lines, "IO_CPU", rf"cpu=(\d+) {LABEL[arch]}=(\d+) serviced=(\d+)")
    retired, = records(lines, "IO_RETIRED", r"tickets=(\d+) reads=2 writes=(\d+) flushes=11 vectors=(\d+) "
                       r"waits=(\d+) failed=0 zeroed=(\d+)")
    at, n, writes, vectors, waits, pages = retired
    check(len(owners) == len(events) == n == writes+13 and pages and not pages % 4096
          and sync[0] < at < done and sum(e[6] for e in events) == vectors and sum(e[7] for e in events) == waits
          and [e[3] for e in events if e[0] > mark] == [5, 6] and events[-1][0] < flush[2][0],
          "bad retirement")
    check([c[1] for c in cpus] == list(range(count)) and sorted(c[2] for c in cpus) == list(range(count))
          and all(c[3] == sum(e[2] == c[1] for e in events) and sync[0] < c[0] < at for c in cpus),
          "bad lane totals")
    if arch in PCI:
        lane, pattern = (("MSIX_LANE", rf"apic=(\d+) bdf={re.escape(bdf)} vector=226") if arch == "x86_64" else
                         ("EXTIOI_LANE", rf"cpuid=(\d+) bdf={re.escape(bdf)} vector=(\d+) cascade=[2-5]"))
        lanes = records(lines, lane, r"cpu=(\d+) "+pattern+r" private=(\d+)")
        check([r[1:3] for r in lanes] == [(i, i) for i in range(count)] and
              all(r[0] < admission and r[-1] > 0 and not r[-1] % 4096 for r in lanes)
              and sum(r[-1] for r in lanes) == pages and waits >= vectors == n, "PCI retirement")
        if arch == "loongarch64":
            check(len({r[3] for r in lanes if 32 <= r[3] <= 255}) == count, "invalid EXTIOI vectors")
    remote = set()
    previous = mount
    for i, ((issued, ticket, origin, executor, target), event) in enumerate(zip(owners, events), 1):
        received, seq, cpu, op, offset, length, irq, _ = event
        check(ticket == seq == i and previous < issued < received and cpu == target and irq
              and not (offset | length) % 512 and offset+length <= size and length <= 4 << 20
              and (op == 6) == (length == 0) and (op != 6 or offset == 0), "invalid ticket")
        previous = received
        if i > n-2:
            check(mark < issued and origin == 256 and executor == target == 0, "late worker")
        else:
            check(received < flush[1][0] and {origin, executor, target} <= on, "absent CPU")
            if interval and interval[0] < issued < interval[1]:
                check(target != 0, "offline target")
            if executor != target:
                remote.add(received)
    stages = transfers(events, commits, flush, mode, enabled)
    detached = continuations(lines, stages, mark)
    drain = records(lines, "IO_DRAIN", r"reservations=(\d+) withdrawn=(\d+) completed=(\d+) local=(\d+) live=0")
    if mode == "async":
        (end, issued, cancelled, completed, local), = drain
        check(events[-3][0] < end < mark and issued == completed+cancelled and local+issued == n-2
              and completed == len(remote) and all(stage[2] in remote for stage in stages),
              "detached worker imbalance")
    else:
        check(not drain and not remote, "unexpected worker")
    return dict(**row, tickets=n, remote=len(remote), continuations=detached, vectors=vectors, waits=waits)


def block_devices(arch, disk, case):
    dev = devices(arch, disk)
    if case == "no-vectors":
        index, = (i for i, arg in enumerate(dev) if arg.startswith("virtio-blk-pci,addr=0x4,"))
        dev[index] += ",vectors=0"
    return dev


def boot_record(cmd):
    # Serial policy lines deliberately cannot distinguish auto from omission.
    root, = (arg for arg in cmd if arg.startswith("virtio-blk-") and ",drive=root," in arg)
    config, = (arg for arg in cmd if arg.startswith("name=opt/glenda/cmdline,string="))
    return json.dumps(dict(smp=cmd[cmd.index("-smp")+1], root=root, fw_cfg=config), indent=2)+"\n"


def read(out, arch, case, size, *, implicit=False):
    log, proof, fsck = [out/(case+ext) for ext in (".log", ".bin", ".fsck")]
    check(proof.read_bytes() == b"B"*4096 and b"Pass 5:" in fsck.read_bytes(), "invalid disk proof")
    evidence = {}
    if implicit:
        p = plan(arch, case, True)
        path = out/(case+".boot.json")
        cmd = ["-smp", str(p["count"])] + block_devices(arch, Path("disk"), case) + kernel_args(p["options"])
        check(path.read_text() == boot_record(cmd), "wrong launch arguments")
        evidence["launch"] = digest(path)
    return dict(**inspect(log.read_text(errors="replace").splitlines(), arch, case, size, implicit=implicit), **evidence,
                log=digest(log), proof=digest(proof), fsck=digest(fsck))


def replay(out):
    meta = json.loads((out/"inputs.json").read_text())
    arches = meta["arches"]
    implicit = "implicit" in meta
    check(not implicit or meta["implicit"] is True, "invalid matrix")
    extensions = (".log", ".bin", ".fsck") + ((".boot.json",) if implicit else ())
    check(arches and set(arches) <= set(LABEL) and len(set(arches)) == len(arches)
          and set(meta["roots"]) == set(arches) and meta["source"] == digest(SOURCE)
          and re.fullmatch("[0-9a-f]{64}", meta["image"]), "wrong input")
    if set(arches).intersection(PCI):
        check(meta["default"] != meta["image"] and re.fullmatch("[0-9a-f]{64}", meta["default"]),
              "missing distinct fallback image")
    result = {}
    for arch in arches:
        root = meta["roots"][arch]
        here = out/arch
        check({p.name for p in here.iterdir()} == {"probe", "cycle-probe", "cycle.c"} | {
            name+ext for name in cases(arch, implicit) for ext in extensions}
            and (here/"cycle.c").read_text() == CYCLE
            and digest(here/"cycle-probe") == root["cycle_probe"]
            and digest(here/"probe") == root["probe"] and re.fullmatch("[0-9a-f]{64}", root["disk"]),
            "wrong evidence set")
        result[arch] = [read(here, arch, case, root["size"], implicit=implicit) for case in cases(arch, implicit)]
    return json.dumps(dict(inputs=meta, runs=result), indent=2)+"\n"


def run(out, arch, case, image, disk, *, implicit=False):
    p = plan(arch, case, implicit)
    with tempfile.TemporaryDirectory() as tmp:
        td = Path(tmp)
        layer = td/"root.ext4"
        shutil.copyfile(disk, layer)
        app = out/("cycle-probe" if case == "cycle" else "probe")
        install = sp.check_output(["debugfs", "-w", "-R", f'write "{app.resolve()}" /ioprobe', layer])
        check(b"Allocated inode:" in install and sp.check_output(
            ["debugfs", "-R", "cat /ioprobe", layer]) == app.read_bytes(), "probe installation")
        cmd = firmware(arch, image.resolve(), td, p["count"])
        if arch == "loongarch64":
            cmd[cmd.index("-m")+1] = "1536"
        if "-accel" not in cmd:
            cmd += ["-accel", "tcg"]
        check(cmd[cmd.index("-accel")+1] == "tcg", "requires TCG")
        cmd += block_devices(arch, layer, case) + kernel_args(p["options"])
        if implicit:
            (out/(case+".boot.json")).write_text(boot_record(cmd))
        with (out/(case+".log")).open("xb") as f:
            sp.run(cmd, stdin=sp.DEVNULL, stdout=f, stderr=sp.STDOUT, timeout=150, check=True)
        (out/(case+".bin")).write_bytes(sp.check_output(["debugfs", "-R", "cat /io-proof", layer]))
        with (out/(case+".fsck")).open("xb") as f:
            sp.run(["e2fsck", "-fn", layer], stdout=f, stderr=sp.STDOUT, check=True,
                   env={**os.environ, "LC_ALL": "C"})


def capture(args):
    images = dict(image=args.image)
    if set(args.arch).intersection(PCI):
        check(args.default_image, "PCI needs --default-image without MSI-X grants")
        images["default"] = args.default_image
    hashes = {key: digest(path) for key, path in images.items()}
    check(len(set(hashes.values())) == len(images), "identical boot images")
    check(len(set(args.arch)) == len(args.arch) and args.min_free >= 0, "invalid options")
    out = args.report
    out.mkdir(parents=True)
    meta = dict(**hashes, source=digest(SOURCE), arches=args.arch, roots={})
    if args.implicit:
        meta["implicit"] = True
    for arch in args.arch:
        here, root = out/arch, args.roots/arch
        here.mkdir()
        build(root/"probe-sysroot", here/"probe", arch, SOURCE)
        (here/"cycle.c").write_text(CYCLE)
        build(root/"probe-sysroot", here/"cycle-probe", arch, here/"cycle.c")
        disk = root/"base.ext4"
        meta["roots"][arch] = dict(disk=digest(disk), size=disk.stat().st_size, probe=digest(here/"probe"),
                                    cycle_probe=digest(here/"cycle-probe"))
    (out/"inputs.json").write_text(json.dumps(meta, indent=2)+"\n")
    for arch in args.arch:
        disk = args.roots/arch/"base.ext4"
        for case in cases(arch, args.implicit):
            while args.min_free and int(Path("/proc/meminfo").read_text().split(
                    "MemAvailable:")[1].split()[0]) < args.min_free*1024:
                time.sleep(5)
            print(arch, case, flush=True)
            run(out/arch, arch, case, images[plan(arch, case, args.implicit)["image"]], disk, implicit=args.implicit)
            read(out/arch, arch, case, meta["roots"][arch]["size"], implicit=args.implicit)
        check(digest(disk) == meta["roots"][arch]["disk"], "changed source disk")
    check(all(digest(path) == hashes[k] for k, path in images.items()), "changed boot media")
    (out/"summary.json").write_text(replay(out))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", type=Path)
    parser.add_argument("--default-image", "--default", "--no-grant-image", type=Path,
                        help="PCI fallback image built with GLENDA_BLK_MSIX=0")
    parser.add_argument("--implicit", action="store_true", help="omit auto and add async and no-vectors controls")
    parser.add_argument("--arch", nargs="+", choices=LABEL, default=list(LABEL))
    parser.add_argument("--roots", type=Path, default=BASE)
    parser.add_argument("--min-free", type=int, default=7168, help="minimum MemAvailable in MiB")
    group = parser.add_mutually_exclusive_group(required=True)
    group.add_argument("--report", type=Path)
    group.add_argument("--replay", type=Path)
    args = parser.parse_args()
    if args.replay:
        check(len(sys.argv) == 3, "use --replay DIR alone")
        summary = replay(args.replay)
        check(summary == (args.replay/"summary.json").read_text(), "changed evidence")
        print(summary, end="")
    elif not args.image:
        parser.error("--report requires --image")
    else:
        capture(args)
