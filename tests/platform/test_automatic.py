"""Host-only automatic policy checks, with optional real report mutations."""
from pathlib import Path
import json
import sys
from tempfile import TemporaryDirectory
import unittest

import automatic as auto
import automatic_report as report

SIZE = 256 << 20


def polling(arch, fallback=False):
    mode = "auto" if fallback else "poll"
    lines = [f"IO_POLICY request={mode} mode=poll cpus=4 journal=0 writeback=0 refill=0"]
    if arch in auto.PCI:
        power = "0x604 sleep_pa=0x0" if arch == "x86_64" else "0x0 sleep_pa=0x100e001c"
        lines += [f"POWER pm1a={power} sleep_va=0x0", "RESOURCE instance=1 virtio=2 transport=2 bdf=0x20 irq=0 pa=0x1"]
    if fallback:
        lines += ["IO_FALLBACK reason=context tickets=0 mode=poll"]
    lines += [f"ROOT_DEVICE bytes={SIZE}", f"ROOT_READ bytes={SIZE} ticks=1 hz=1 chains=64 kicks=8 batch=8"]
    if arch not in auto.PCI:
        lines += [f"ROOT_IRQ {auto.LABEL[arch]}=0 irq=48 batches=8 vectors=8 waits=8 retired=1"]
    lines += ["JOURNAL status=0", "MOUNT root=2", "COMMIT seq=1 blocks=2", "FLUSH status=0",
              "COMMIT seq=2 blocks=1", "FLUSH status=0", "TEST_IO_RELOADED", "TRACE t=1 a=1003 b=0x1 c=0x0 d=0x1"]
    lines += [f"CPU_WORK cpu={i} entries=1 calls=1 services=1 dispatch=1 timers=0" for i in range(4)]
    lines += ["CPU_RETIRED count=4", "FLUSH status=0",
              "SYNC_STATS count=3 barriers=11 total_ns=1 read_ns=0 write_ns=0 flush_ns=1", "ENVIRONMENT_REAPED"]
    return [s if s.startswith("TEST_") else "GLENDA:"+s for s in lines]


class Automatic(unittest.TestCase):
    def test_matrix(self):
        self.assertEqual(sum(len(auto.cases(a)) for a in auto.LABEL), 26)
        for arch in auto.LABEL:
            for case in auto.cases(arch):
                plan = auto.plan(arch, case)
                self.assertNotIn("glenda.smp.", plan["options"])
                self.assertEqual(plan["image"] == "default", case == "fallback")
                self.assertEqual(plan["count"], 1 if case == "one" else 4)
                if plan["mode"] == "poll":
                    lines = polling(arch, case == "fallback")
                    self.assertEqual(auto.inspect(lines, arch, case, SIZE)["tickets"], 0)
                    for bad in (lines[1:], lines+[lines[0]], lines+["GLENDA:IO_RECEIPT ticket=1"],
                                lines+["GLENDA:IO_FALLBACK reason=context tickets=0 mode=poll"],
                                [s for s in lines if "TEST_IO" not in s], lines[:-1]):
                        with self.assertRaises((RuntimeError, ValueError)):
                            auto.inspect(bad, arch, case, SIZE)

    def test_implicit(self):
        self.assertEqual(sum(len(auto.cases(a, True)) for a in auto.LABEL), 32)
        for arch in auto.LABEL:
            for case in auto.cases(arch, True):
                plan = auto.plan(arch, case, True)
                args = ["-smp", str(plan["count"])] + auto.block_devices(arch, Path("disk"), case)
                record = json.loads(auto.boot_record(args + auto.kernel_args(plan["options"])))
                self.assertEqual("glenda.blk.runtime" in record["fw_cfg"], case in ("async", "poll"))
                self.assertEqual("vectors=0" in record["root"], case == "no-vectors")
                if case in ("async", "poll"):
                    self.assertIn("glenda.blk.runtime="+case, record["fw_cfg"])
                if case in ("fallback", "no-vectors"):
                    self.assertEqual(plan["image"], "default")
                    lines = polling(arch, True)
                    self.assertEqual(auto.inspect(lines, arch, case, SIZE, implicit=True)["tickets"], 0)
                    with self.assertRaises(RuntimeError):
                        auto.inspect(lines, arch, "poll", SIZE, implicit=True)
                if case == "async":
                    with self.assertRaises(RuntimeError):
                        auto.inspect(polling(arch), arch, case, SIZE, implicit=True)
        with self.assertRaises(RuntimeError):
            auto.plan("x86_64", "no-vectors")

    def test_launch_record(self):
        arch, case = "x86_64", "no-vectors"
        plan = auto.plan(arch, case, True)
        root = auto.block_devices(arch, Path("temp.ext4"), case)
        record = auto.boot_record(["-smp", "4"] + root + auto.kernel_args(plan["options"]))
        with TemporaryDirectory() as tmp:
            here = Path(tmp)
            (here/(case+".log")).write_text("\n".join(polling(arch, True)))
            (here/(case+".bin")).write_bytes(b"B"*4096)
            (here/(case+".fsck")).write_bytes(b"Pass 5:")
            launch = here/(case+".boot.json")
            launch.write_text(record)
            self.assertEqual(auto.read(here, arch, case, SIZE, implicit=True)["launch"], auto.digest(launch))
            for bad in (record.replace(",vectors=0", ""), record.replace("batch=8", "batch=8 glenda.blk.runtime=auto"),
                        record.replace('"4"', '"1"')):
                launch.write_text(bad)
                with self.assertRaises(RuntimeError):
                    auto.read(here, arch, case, SIZE, implicit=True)

    def test_cycle(self):
        lines = ["GLENDA:DRAIN_BEGIN cpu=0 issued=0 running=0 queued=0",
                 "GLENDA:DRAIN_END cpu=0 returned=0 skipped=0 interrupted=0 full=0",
                 "GLENDA:CYCLE_CLOSE cpu=0 entries=3 remaining=3", "GLENDA:CYCLE_OPEN cpu=0 turns=1 timer_ticks=4",
                 "GLENDA:CONTROL_WAKE cpu=0 sent=2 consumed=2 waits=2 cancelled=0",
                 "GLENDA:CYCLE_END cpu=0 entries=4 turns=1 closing=0 timer_ticks=4"]
        self.assertEqual(auto.cycle(lines, "cycle", 6), (2, 3))
        for bad in (lines[:-1], lines[::-1], lines + ["GLENDA:CYCLE_BUSY cpu=0 reason=queue"]):
            with self.assertRaises((RuntimeError, ValueError)):
                auto.cycle(bad, "cycle", 6)

    def test_chain(self):
        stage = [("IO_WRITEBACK", [0, 4096], 2), ("IO_JOURNAL", [5], 6)]
        lines = ["GLENDA:IO_WRITEBACK id=2 offset=0 bytes=4096", "GLENDA:IO_PENDING id=2 slot=1 tid=1 generation=1",
                 "", "GLENDA:IO_JOURNAL id=3 phase=5", "GLENDA:IO_PENDING id=3 slot=1 tid=1 generation=1",
                 "GLENDA:IO_RESUME id=2 slot=1 tid=1 turns=2 leases=3 peers=0 overlap=0 cancel=0 status=3", "",
                 "GLENDA:IO_RESUME id=3 slot=1 tid=1 turns=2 leases=3 peers=0 overlap=0 cancel=0 status=0"]
        self.assertEqual(auto.continuations(lines, stage, 8), 2)
        for key in ("id=2", "offset=0", "generation=1", "cancel=0", "status=3"):
            bad = "\n".join(lines).replace(key, key+"9", 1).splitlines()
            with self.assertRaises(RuntimeError):
                auto.continuations(bad, stage, 8)


def mutations(out):
    summary = auto.replay(out)
    auto.check(summary == (out/"summary.json").read_text(), "changed summary")
    data = json.loads(summary)["inputs"]
    implicit = data.get("implicit", False)
    if set(data["arches"]) == set(auto.LABEL):
        index = json.loads(report.report(out))
        total = index["totals"]
        auto.check(total["boots"] == (32 if implicit else 26) and total["fallback"] == (4 if implicit else 2)
                   and total["tickets"] == sum(r["tickets"] for rows in json.loads(summary)["runs"].values()
                                               for r in rows), "incorrect index")
    rejected = 0
    for arch in data["arches"]:
        for case in auto.cases(arch, implicit):
            lines = (out/arch/(case+".log")).read_text(errors="replace").splitlines()
            size = data["roots"][arch]["size"]
            for key in ("IO_POLICY", "IO_FALLBACK", "CPU_PARK", "CYCLE_OPEN", "IO_OWNER", "IO_DRAIN",
                        "IO_RETIRED", "IO_RECEIPT", "IO_PENDING", "IO_WRITEBACK", "IO_COMMIT_WRITE", "IO_RESUME",
                        "CPU_RETIRED", "COMMIT", "SYNC_STATS", "FLUSH"):
                index = next((i for i, s in enumerate(lines) if s.startswith("GLENDA:"+key+" ")), None)
                if index is None:
                    continue
                try:
                    auto.inspect(lines[:index]+lines[index+1:], arch, case, size, implicit=implicit)
                except (RuntimeError, ValueError):
                    rejected += 1
                    continue
                raise AssertionError((arch, case, key))
    print(f"Rejected {rejected} deletions in memory")


if __name__ == "__main__":
    if sys.argv[1:2] == ["--replay"]:
        mutations(Path(sys.argv[2]))
    else:
        unittest.main()
