"""Log verifier unit tests only. These do not constitute boot evidence."""
from pathlib import Path
import sys
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
import check

PRE = """GLENDA:SERVICE chimera
GLENDA:CHIMERA mode={} cpus=1
XNU Mach: KHB1 Accept console online
XNU Mach: full 32 Yield Idle console progress
XNU Mach: full 32 unique completions drained
XNU Mach: IPI masked retained acknowledged Idle
XNU Mach: kernel_startup_bootstrap SCHED clock online
XNU Mach: kernel_bootstrap KHI profile VM IPC task_create_internal online
XNU Mach: kernel_thread_create init_thread retired fixed CTID ledger stack bound CPU bind clock verified
XNU Mach: thread_create_internal A B private ports checked
XNU Mach: rejected SP TLS x18 tagged-PC PSTATE x29 LR FAR ESR FP SIMD unknown-SVC
"""
RUN = """XNU Mach: task A blocked
XNU Mach: A task holds=2 thread stops=1 APC pending
XNU Mach: full 32 independent block reads=2 IRQ visible
XNU Mach: block read verified IRQ acknowledged
XNU Mach: task B wake A
XNU Mach: A resumed after nested holds mismatched resumes refused
XNU Mach: timer AST_PREEMPT B requeued
XNU Mach: task A resumed exited
XNU Mach: ARM_THREAD_STATE64 x19-x28 bank cleared restored A=1 B=2 short=denied
XNU Mach: IPC dead names A B private refs=2 underflow denied stale cleared
XNU Mach: Mach activity traps=4 count=0,17 refused target=denied address=denied
XNU Mach: task zone live=1,2,3,2,1 ledgers=2 released=2
XNU Mach: task B resumed exited
XNU Mach: task_terminate_internal abort APC reaped A B
XNU Mach: DualQ drained
"""
END = """GLENDA:CHIMERA retired monitor_calls=72
GLENDA:STOPPED {}
"""


class Traces(unittest.TestCase):
    def verify(self, mode, src, replacements):
        payload = src.replace("\n", "\r\n").encode()
        self.assertEqual(check.markers(payload, mode, check.MACH), 72)
        for old, new in replacements:
            with self.subTest(old=old, new=new):
                self.assertIn(old.encode(), payload)
                with self.assertRaises(RuntimeError):
                    check.markers(payload.replace(old.encode(), new.encode()), mode, check.MACH)

    def test_management(self):
        image = "b" * 64
        data = f"""Glenda UEFI: GMI1 Chimera approved
GLENDA:APPROVED GMI1 Chimera modules=4 instances=4 bindings=2
GLENDA:RESIDENT execution=online memory=online allocation=ok stale=denied
GLENDA:VIEW partition=1 version=1 resources=7 stale=denied transport=0510
GLENDA:MANAGER mode=1 el=0 admin=0 denied=2 backend=2 machine=183 cpus=1 devices=7 slices=4 manager={"a"*64} image={image}
GLENDA:CHIMERA mode=XnuVm
GLENDA:MANAGER running state_seq=3
KHB1 Accept console online
GLENDA:VIEW closed=1 retired=1
GLENDA:MODULE mode=1 registration=0520 grants=6 lifecycle=1,2,3,4,5 retired=1
GLENDA:MANAGER stopped state_seq=5 calls=9 mappings=0
GLENDA:CHIMERA retired monitor_calls=105
"""
        def proof(text):
            return check.management(text.encode(), "XnuVm", "user", 4, image)
        self.assertEqual(proof(data)["manager_sha256"], "a"*64)
        for required in ("GMI1", "instances=4", "execution=online", "resources=7",
                         "stale=denied", "transport=0510", "el=0", "admin=0",
                         "denied=2", "slices=4", "registration=0520", "grants=6",
                         "closed=1", "lifecycle=1,2,3,4,5", "mappings=0", image):
            with self.subTest(marker=required), self.assertRaises(RuntimeError):
                proof(data.replace(required, "missing"))
        with self.assertRaises(RuntimeError):
            proof(data + "GLENDA:VIEW closed=1 retired=1")

    def test_retained_resets(self):
        mode = "XnuVm"
        summary = "GLENDA:VM1 Go handoffs=245 resumes=245 suspended_scan=1"
        full = "XNU Mach: slow 64 NoResource Poll Cancel immutable\n"
        free = "XNU Mach: slow 64 Poll Forget stale checked reused=1\n"
        data = "retaining EL2\n" + PRE.format(mode) + RUN + summary + "\n" + END.format(mode)
        data = data.replace("XNU Mach: full 32 Yield",full + "XNU Mach: full 32 Yield")
        data = data.replace("XNU Mach: task B wake",free + "XNU Mach: task B wake")
        check.markers(data.encode(),mode,check.MACH,slow=64)
        for bad in (data.replace(free, ""), data.replace(full, ""), data.replace(free, full)):
            with self.assertRaises(RuntimeError):
                check.markers(bad.encode(),mode,check.MACH,slow=64)
        with self.assertRaises(RuntimeError):
            check.markers(data.encode(),mode,check.MACH)

    def test_handoffs(self):
        mode = "XnuVm"
        summary = "GLENDA:VM1 Go handoffs=12 resumes=12 suspended_scan=1"
        data = "retaining EL2\n" + PRE.format(mode) + RUN + summary + "\n" + END.format(mode)
        self.verify(mode, data, [
            ("resumes=12", "resumes=11"), (summary, ""), (summary, summary+"\n"+summary),
            ("handoffs=12 resumes=12", "handoffs=0 resumes=0"),
            ("suspended_scan=1", "suspended_scan=10"),
            ("restored A=1 B=2", "restored A=1 B=1"),
            ("x19-x28", "x19-x21"), ("PSTATE x29 LR FAR ESR", ""),
            ("short=denied", "short=accepted"),
            ("Mach activity traps=4", "Mach activity traps=3"),
            ("refs=2 underflow denied", "refs=1"), ("stale cleared", "stale live"),
            ("task holds=2", "task holds=1"), ("abort APC", "missing"),
            ("init_thread retired", "init_thread retained"),
            ("thread_create_internal", "thread template")])

    def test_actual_zero_index_required(self):
        mode = "XnuVm"
        summary = "GLENDA:VM1 Go handoffs=4096 resumes=4096 suspended_scan=1"
        data = PRE.format(mode) + RUN + summary + "\n" + END.format(mode)
        original = ("retaining EL2\n" + data).replace("calls=72", "calls=4100").encode()
        marker = b"XNU Mach: avail used 65535 0 1 seq=65537\n"
        label = b"XNU Mach: IPI masked"
        complete = original.replace(label, marker + label)
        self.assertEqual(check.markers(complete, mode, check.MACH, True), 4100)
        for trace in (original, complete.replace(b"calls=4100", b"calls=72"),
                      complete.replace(b"65535 0 1", b"65535 1 2"),
                      complete.replace(marker, marker + marker)):
            with self.assertRaises(RuntimeError):
                check.markers(trace, mode, check.MACH, True)

    def test_build_evidence(self):
        header = b"4 ISA(s), kernel FatELF SHA-256 " + b"a" * 64 + b"\n"
        host = b"GLENDA:KHI host permits=20 irq=3 inside=2 charged_ticks=100"
        host += b"\nGLENDA:KHI hosted STW entries=17 irq=3 reachable=2 reclaimed=1 released=2 stale=1 denied=1\n"
        data = header + host
        self.assertEqual(check.evidence(data, "XnuHosted", False)["inside"], 2)
        for output, sliced in ((host, False), (header + data, False), (data, True),
                               (header, False), (data.replace(b"a" * 64, b"bad"), False)):
            with self.assertRaises(RuntimeError):
                check.evidence(output, "XnuHosted", sliced)

    def test_external(self):
        mode = "XnuHosted"
        data = ("GLENDA:KHS1 roles=6 rx=8192 ro=4096 rw=786432 stack=65536 TLS=0x4000\n" +
                PRE.format(mode) +
                "GLENDA:KHI EL0 mode=1 svc=4 resume=2,2,2,3 ext=520 decisions=4 root=retired\n"
                "XNU Mach: EL0 mach_timebase_info_trap activity_id=1,3 resumed exited\n" + RUN +
                "GLENDA:KHI host permits=32 irq=6 inside=3 charged_ticks=224\n"
                "GLENDA:KHI hosted STW entries=26 irq=6 reachable=2 reclaimed=1 released=2 stale=1 denied=1\n"
                "GLENDA:KHI Leave kind=2 status=0\n" + END.format(mode))
        self.verify(mode, data, [
            ("decisions=4", "decisions=1"), ("root=retired", "root=active"),
            ("inside=3", "inside=0"), ("irq=6", "irq=2"), ("irq=6", "irq=32"),
            ("charged_ticks=224", "charged_ticks=0"), ("svc=4", "svc=2")])


if __name__ == "__main__":
    unittest.main()
