# Native wait deadlines and service gate

[Reproduction, counter semantics and test boundaries](smp.md#earlier-alarms-and-serialized-service-time).
The same contention, park and batch sources were used as in the earlier
runs. The alarm probe inserts eight 40 ms deadlines ahead of one-second
waits. All results are individual QEMU TCG observations. The per-ISA
JSON contains CPU-level sums, maxima, frame overlap, operation counts,
kernel FatELF, image, source and serial log digests.

## Alarm ownership

Each row lists 2, 4 and 8 virtual CPUs, respectively. The serial case
ran the same workload without a parallel scheduler. Park calls compare
the [one-millisecond scan](smp-contention.md) with deadline selection.
The alarm probe checks the earlier IPI path and a change of timer CPU.
The old and new park measurements are separate boots under varying
host load. A call can return on an interrupt before timer expiry.

| ISA | Park calls before | Park calls after | Earlier requests | Timer CPU changes |
|---|---|---|---|---|
| x86_64 | 564 / 565 / 562 | 151 / 109 / 114 | 8 / 8 / 8 | 15 / 24 / 25 |
| aarch64 | 553 / 564 / 565 | 111 / 104 / 107 | 8 / 8 / 8 | 12 / 28 / 28 |
| riscv64 | 528 / 543 / 550 | 109 / 107 / 103 | 8 / 8 / 8 | 12 / 25 / 26 |
| loongarch64 | 497 / 536 / 536 | 111 / 107 / 106 | 8 / 8 / 8 | 13 / 23 / 23 |

## Serialized service

The table uses sums across CPUs divided by total measured gate entries.
Wait and hold are guest microseconds per entry. Visits include resumed
work and periodic scans. A batch can include suffixes from different
threads even though each ring has only 16 entries. Peak counts received
operations in a single visit. Waiting intervals from different CPUs can
overlap. These figures cannot be summed as elapsed application time.

| ISA | Probe | CPUs | Entries | Wait | Hold | Multi-request visits | Peak |
|---|---|---:|---:|---:|---:|---:|---:|
| x86_64 | alarm | 2 | 1619 | 16.72 | 106.27 | 0 | 1 |
| x86_64 | alarm | 4 | 1569 | 18.07 | 112.82 | 0 | 1 |
| x86_64 | alarm | 8 | 1572 | 16.90 | 118.62 | 0 | 1 |
| x86_64 | park | 2 | 469 | 30.58 | 360.06 | 0 | 1 |
| x86_64 | park | 4 | 460 | 29.60 | 192.32 | 0 | 1 |
| x86_64 | park | 8 | 471 | 29.66 | 240.20 | 0 | 1 |
| x86_64 | contention | 2 | 5509 | 18.48 | 87.37 | 0 | 1 |
| x86_64 | contention | 4 | 5127 | 50.57 | 99.49 | 0 | 1 |
| x86_64 | contention | 8 | 4897 | 48.87 | 88.31 | 0 | 1 |
| x86_64 | batch | 2 | 289 | 32.97 | 239.72 | 50 | 28 |
| x86_64 | batch | 4 | 289 | 53.27 | 239.04 | 50 | 28 |
| x86_64 | batch | 8 | 285 | 80.62 | 293.14 | 49 | 28 |
| aarch64 | alarm | 2 | 1514 | 26.45 | 224.34 | 0 | 1 |
| aarch64 | alarm | 4 | 1290 | 34.75 | 205.06 | 0 | 1 |
| aarch64 | alarm | 8 | 1404 | 37.94 | 201.80 | 0 | 1 |
| aarch64 | park | 2 | 475 | 1072.93 | 1442.29 | 0 | 1 |
| aarch64 | park | 4 | 455 | 72.36 | 272.34 | 0 | 1 |
| aarch64 | park | 8 | 461 | 76.48 | 623.99 | 0 | 1 |
| riscv64 | alarm | 2 | 1280 | 21.09 | 241.49 | 0 | 1 |
| riscv64 | alarm | 4 | 1263 | 34.16 | 211.69 | 0 | 1 |
| riscv64 | alarm | 8 | 1270 | 22.25 | 223.47 | 0 | 1 |
| riscv64 | park | 2 | 464 | 28.76 | 362.90 | 0 | 1 |
| riscv64 | park | 4 | 476 | 44.13 | 286.85 | 0 | 1 |
| riscv64 | park | 8 | 471 | 42.26 | 256.10 | 0 | 1 |
| loongarch64 | alarm | 2 | 1328 | 31.54 | 214.01 | 0 | 1 |
| loongarch64 | alarm | 4 | 1343 | 30.67 | 179.57 | 0 | 1 |
| loongarch64 | alarm | 8 | 1294 | 35.07 | 243.41 | 0 | 1 |
| loongarch64 | park | 2 | 480 | 36.58 | 248.59 | 0 | 1 |
| loongarch64 | park | 4 | 472 | 57.64 | 385.76 | 0 | 1 |
| loongarch64 | park | 8 | 462 | 51.27 | 286.16 | 0 | 1 |

## Decisions and remaining costs

* Give fixed word deadlines a one-shot timer and keep the bounded scan
  for waits that can change through signals or external devices. An
  untimed word has no alarm. The bounded slot set can be scanned on
  deadline changes without a new allocator, timer heap or per-CPU queue.
  Cancellation and reuse update that same slot.
* Keep service execution serialized. Native dispatch currently shares
  the invocation identity, service record and mapped aliases. Signal
  delivery also consumes state in the Unix process service. Independent
  service calls would require private execution state and coordinated
  cancellation and mapping changes.
* Releasing the gate between operations could shorten a long visit.
  A safe design must preserve the pending reply identity, remaining
  queue order, flow control and the signed service state. In these
  AMD64 batch runs, mean wait increased with CPU count and peak visit
  size remained 28. This is evidence for measuring a bounded service
  budget before changing the default.

### Long service visits

The ARM64 two-CPU park log includes one CPU with a maximum hold of
30,141,380 ticks and the other with a maximum wait of 30,135,569 ticks.
At 62.5 MHz both are about 482 ms. A single long visit dominates those
means. The eight-CPU park case also has a hold above 160 ms. The counters
include time when the host may have descheduled a virtual CPU. They
identify neither the triggering operation nor the reason for the delay.
The observations are retained in the per-CPU summaries.
