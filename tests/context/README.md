# Guest FP context isolation

Run from the repository root with the existing Alpine system fixtures,
probe sysroots and a built image for the selected targets.

```sh
python3 tests/context/guest.py --output target/context/run-01 aarch64 riscv64 x86_64 loongarch64
python3 tests/context/guest.py --output target/context/run-02 --lsx-only loongarch64
```

Use a fresh output directory for each run. The default image directory is
`target/image/glenda-alpine/release/universal`. The runner verifies the fixture digest and dynamic musl
PIE, installs the executable on a private ext4 clone and boots one virtual CPU
per guest through the Alpine console harness. It checks the shell exit status,
pass marker, guest shutdown and offline filesystem consistency.

Each process in a fork pair performs 128 raw sched_yield calls with distinct
per-process, per-round bit patterns. The assembly saves the caller's state,
loads the test patterns and takes a snapshot before restoring the caller's
state. C checks every 64-bit lane of AArch64 Q0–Q31 plus FPSR and FPCR, or
RV64 F0–F31 plus FCSR. AMD64 checks XMM and MXCSR. RVV and SVE are outside this test.

On LoongArch64 the probe compares CPUCFG.2 with AT_HWCAP, verifies FCSR
and all eight FCC bits, and checks every lane of all 32 vector registers.
The normal LA464 run requires LASX. The second run disables LASX in QEMU
and requires LSX. The signal handler records the extension header and data
address to check the magic, size and alignment against the
[Linux LoongArch signal ABI](https://github.com/torvalds/linux/blob/v6.12/arch/loongarch/include/uapi/asm/sigcontext.h).
These runs exercise the same kernel image.

After a pipe rendezvous the child sleeps for 50 ms and sends SIGUSR1. The
parent runs a bounded integer loop with live FP state and no system calls.
On a single vCPU the sleeping child must get CPU time to interrupt this loop.
The handler replaces the complete FP state with a third pattern. After signal
return the parent verifies the interrupted pattern and reports its spin count.
Early delivery (under 1,000 iterations) and missing delivery both fail. This
checks asynchronous progress without assuming a fixed scheduler quantum or
counting switches per yield.

For a separate check of AMD64 user transitions on multiple processors,
see the [Q35 ring-three probe](ring3/README.md).
