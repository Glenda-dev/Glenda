# Directed scheduler interrupt probe

Run from the repository root with the cached offline build dependencies,
the four QEMU system emulators, EDK II and Python 3.11 or newer. For RV64, prepare the host tool with
`sh tools/prepare-genfw.sh` or set `GLENDA_GENFW` to the executable.

```sh
python3 -B tests/context/ipi/run.py --report /tmp/ipi-new
python3 -B tests/context/ipi/run.py --replay /tmp/ipi-new
```

The report directory must be new. Pass `--glenda PATH` to reuse a compatible
build tool. Each target uses a disposable source copy, release development
slice, read-only EFI system partition, private variable store and two CPUs.
The probe is linked only in the disposable copy. The original boot tests must
also pass. Replay verifies the serial events and the stored SHA-256 of each
log. The digest provides a consistency check for the report.

Each CPU takes both roles. The receiver first waits for a directed interrupt,
then runs a private user mapping that writes a marker and loops without a
system call. Only after observing that write can the peer request preemption.
For another 32 rounds per direction the receiver masks interrupts in the
kernel, asks the peer to kick it and checks the hardware pending state before
entering idle and again before restoring the saved user context. The probe
reads LAPIC IRR bit 33, ICC_HPPIR1_EL1, sip.SSIP or IOCSR IPI status bit 1.
Requests are serialized to avoid counting coalesced sends as separate events.

In the last masked round each receiver also waits for the timer pending bit
before restoring the task. If the timer wins, the still-pending scheduler
interrupt must be observed on the next entry. If the IPI wins, the worker
cancels the local deadline and drains any latched APIC timer.

The final user interval ends with the local timer alone. The test checks that
the interrupt counters did not advance. Each return checks the saved PC,
integer registers, TLS, a floating-point register and the kernel translation
root. AMD64 additionally checks GS and the high half of YMM0. The LoongArch
probe uses scalar FP. Each CPU also rejects out-of-range and offline targets.
The trace requires 66 idle wakeups, 66 user preemptions, 128 observed pending
interrupts, two simultaneous pending pairs and two timer-only returns. A firmware timeout, fault or hang fails
the trial. The two-core test exercises delivery and context preservation.
It provides no hardware latency guarantee and no proof of scaling.
