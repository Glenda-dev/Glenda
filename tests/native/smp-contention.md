# Native wait contention on QEMU TCG

[Reproduction commands and metric definitions](smp.md#contention-and-parked-waiters)
cover the static Native SDK and the four CPU counts. Each architecture's
`smp-contention-*.json` preserves individual runs with kernel FatELF,
image, workload and serial log SHA-256 digests. Replay requires the
original report directory and its four serial logs.

The isolated build used 4dce3ce with the cross-architecture IPI and
Native changes through the independent endpoint experiment. The phases
share the same pthread source. The baseline scanned blocked replies
periodically and chose waiters by slot. The fifo phase records wait order
and processes explicit wake hints before leaving the service gate.
The notification phase excludes untimed word waits from periodic scans.
Idle CPUs wait for an interrupt. One idle CPU can hold a bounded 1 ms
alarm for timed waits and services requiring a scan. An active worker can
also perform a due scan. Idle call counts represent entries to the wait
primitives, which can return immediately on a pending interrupt.

The table shows four virtual CPUs. Lock and turn rates are events per
guest second. P95 is in milliseconds. Jain is the mean of two first-half
indices. Each row is one boot. The second AMD64 baseline boot reused
the original kernel after an incremental build retained its timestamps.
The recorded digests distinguish it from both updated builds.

| ISA | Phase | Lock/s | Lock P95 | Turn/s | Turn P95 | Jain |
|---|---|---:|---:|---:|---:|---:|
| x86_64 | baseline | 1348 | 6.33 | 293 | 14.20 | 0.855 |
| x86_64 | baseline | 1419 | 6.69 | 290 | 13.96 | 0.921 |
| x86_64 | fifo | 1246 | 7.78 | 440 | 9.90 | 0.981 |
| x86_64 | fifo | 1218 | 7.18 | 452 | 9.02 | 0.907 |
| x86_64 | notification | 1226 | 7.00 | 401 | 11.18 | 0.926 |
| x86_64 | notification | 1452 | 7.95 | 416 | 11.83 | 0.902 |
| aarch64 | baseline | 1421 | 6.68 | 286 | 14.39 | 0.879 |
| aarch64 | fifo | 1267 | 8.95 | 457 | 9.53 | 0.965 |
| aarch64 | notification | 1100 | 7.42 | 397 | 14.16 | 0.967 |
| riscv64 | baseline | 1186 | 6.81 | 264 | 17.30 | 0.912 |
| riscv64 | fifo | 1095 | 9.98 | 272 | 15.54 | 0.942 |
| riscv64 | notification | 1165 | 7.87 | 324 | 14.02 | 0.903 |
| loongarch64 | baseline | 775 | 10.13 | 234 | 16.56 | 0.978 |
| loongarch64 | fifo | 776 | 11.98 | 275 | 16.15 | 0.926 |
| loongarch64 | notification | 698 | 11.48 | 232 | 18.40 | 0.923 |

These are short TCG runs with concurrent host activity. The single CPU
uses the serial dispatch path. Emulation cost, lock contention, different
numbers of service calls and host scheduling affect the measurements.
The directed wake phase improved four-core turn throughput on AMD64
and ARM64 while reducing lock throughput on both. The observations do
not establish hardware latency, linear scaling or a fairness guarantee.

On AMD64 and ARM64, the notification runs reduced four-core turn rates
relative to fifo, while still exceeding baseline. In the two-core runs
the first 64 lock acquisitions sometimes went to just two workers
(Jain 0.5). Ordering registered waiters does not determine when a
runnable peer will first contend or when userspace can reacquire a lock.

## Design decisions

* Keep one logical service owner at a time. A producer drains wake hints
  under the existing gate, rechecking the live reply and thread slot.
  This avoids a second set of settlements by competing consumers. A slow
  service can still delay other callers.
* Prefer registered order per task and word over slot order. Requeue
  joins the destination tail. The bounded queue costs a scan of at most
  64 entries. It needs no unbounded allocation or global timestamp.
* Keep one alarm for waits that need time or device progress instead of
  polling from every idle CPU. Untimed word waits rely on explicit wake
  or cancellation. Removal of the last timer user kicks the holder.
  The ready/stop recheck follows sleeper publication, so an earlier
  notification is visible and a later IPI can remain pending.
  A real per-device completion channel could remove further scans.
* The notification runs observed zero idle alarm calls in every SMP
  contention case and both types of wait in every SMP park case. The
  two-core fairness loss motivates a separate dispatch experiment.
