# Native Rootfs pthread SMP

Run from the checkout with a built four-slice Native SDK. The static run needs
the four stripped-capable static entry images and each sysroot's libc.a.
The dynamic run uses the SDK's pthread staging files and signed interpreter.

```sh
python3 -B tests/native/smp.py --arch x86_64 --sdk "$SDK" --glenda "$GLENDA" --report /tmp/native-x86
python3 -B tests/native/smp.py --arch x86_64 --sdk "$SDK" --dynamic --glenda "$GLENDA" --report /tmp/native-dynamic
python3 -B tests/native/smp.py --replay /tmp/native-x86
```

The same commands accept aarch64, riscv64 and loongarch64. Use --image FILE
in place of --sdk to exercise an already signed image containing this workload.
Each measurement boots the same read-only ESP with 2 GiB and 1, 2, 4 or 8
CPUs. QEMU uses its normal TCG configuration. Leave GLENDA_X86_ACCEL unset.
The workload is a single Native process. Four pthreads rendezvous through
user memory, maintain separate TLS and errno, run four rounds of eight million
32-bit arithmetic steps, call getpid and write, and return independently checked
results through pthread_join. The initial thread checks all four joins and exits.
Serial logs include preparation, individual exit and whole-process exit.

The controller counts syscall traps separately from B2 requests. It measures
time just around tasks::run_on using the CPU clock sampled in the guest.
The reported pair is the largest observed intersection with another CPU's most
recent completed interval for a different TID. It includes trap entry and return.
It is evidence of overlapping guest execution intervals. It cannot establish
host CPU residency, speedup, hardware latency or isolation. The single-CPU
reference uses the serial scheduler. At least two CPUs must process syscalls
and timer preemptions in each multicore run, with observed idle and user IPIs
and at least one millisecond of overlapping guest intervals. With five
threads, some CPUs can legitimately have no user traps in the eight-CPU run.

Replay checks raw serial hashes, the C source hash, state transitions, distinct
IPC and stack addresses, per-CPU counts and both measured intervals. It tests
rejection of missing overlap, missing timer preemption and failed arithmetic.
The recorded ESP digest is for separate comparison with the retained image.
Only portable summaries are checked in. Replaying requires the original logs.

The included static measurements used 4dce3ce with the four-ISA IPI series
and Native scheduler in an isolated checkout. Intermediate machine-specific
initialization changes were confined to their own architecture. They predate
the dynamic-interpreter extension. No shared service stack is entered
concurrently. A single Native service gate serializes B2 processing on the
CPU owning the syscall. Managed Go handover and ARM EL2 use their original
serial paths.
