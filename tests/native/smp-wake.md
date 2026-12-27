# Native wake policy comparison

[Reproduce with the same kernel and static pthread workload](smp.md#same-image-wake-policy-control).
Two trials per cell used QEMU TCG and a shared host. The AMD64 run
also checked default and invalid selections with `--check-options`.
The per-ISA JSON files retain both trials, service counts, delivery
counters, guest timestamps, latency percentiles and evidence digests.

Rates pool the two measured guest intervals for each phase. Jain is
the mean of four first-half indices. Other columns sum events across
the two boots. Idle and user are delivered IPIs. Probes count reads
of the advisory mask. Clears count atomic clear operations on claim.
Claimed counts set bits observed in those operations. Changed counts
decisions that differed from rotating among the same runnable set.

| ISA | CPUs | Policy | Lock/s | Turn/s | Jain | Changed | Probes | Clears | Claimed | Idle | User |
|---|---:|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|
| x86_64 | 2 | round | 1469 | 382 | 0.637 | 0 | 0 | 0 | 0 | 868 | 14 |
| x86_64 | 2 | hint | 1302 | 367 | 0.662 | 24 | 10067 | 10087 | 1242 | 847 | 17 |
| x86_64 | 4 | round | 1293 | 440 | 0.934 | 0 | 0 | 0 | 0 | 1258 | 16 |
| x86_64 | 4 | hint | 1190 | 371 | 0.939 | 1 | 10691 | 10684 | 1340 | 1374 | 16 |
| x86_64 | 8 | round | 1087 | 350 | 0.970 | 0 | 0 | 0 | 0 | 1319 | 14 |
| x86_64 | 8 | hint | 1336 | 401 | 0.889 | 2 | 10342 | 10327 | 1269 | 1311 | 13 |
| aarch64 | 2 | round | 1344 | 503 | 0.638 | 0 | 0 | 0 | 0 | 662 | 4 |
| aarch64 | 2 | hint | 1368 | 420 | 0.532 | 4 | 9283 | 9283 | 1113 | 740 | 5 |
| aarch64 | 4 | round | 1114 | 390 | 0.933 | 0 | 0 | 0 | 0 | 1269 | 4 |
| aarch64 | 4 | hint | 1051 | 455 | 0.966 | 0 | 9729 | 9720 | 1210 | 1244 | 4 |
| aarch64 | 8 | round | 1175 | 368 | 0.920 | 0 | 0 | 0 | 0 | 1324 | 6 |
| aarch64 | 8 | hint | 1002 | 410 | 0.956 | 0 | 10104 | 10096 | 1281 | 1347 | 8 |
| riscv64 | 2 | round | 1108 | 330 | 0.646 | 0 | 0 | 0 | 0 | 745 | 17 |
| riscv64 | 2 | hint | 1087 | 370 | 0.545 | 3 | 9248 | 9248 | 1161 | 711 | 18 |
| riscv64 | 4 | round | 961 | 302 | 0.935 | 0 | 0 | 0 | 0 | 1314 | 18 |
| riscv64 | 4 | hint | 1012 | 334 | 0.940 | 0 | 10108 | 10095 | 1225 | 1269 | 15 |
| riscv64 | 8 | round | 831 | 280 | 0.981 | 0 | 0 | 0 | 0 | 1475 | 16 |
| riscv64 | 8 | hint | 911 | 352 | 0.942 | 0 | 9803 | 9781 | 1200 | 1261 | 15 |
| loongarch64 | 2 | round | 768 | 248 | 0.791 | 0 | 0 | 0 | 0 | 882 | 5 |
| loongarch64 | 2 | hint | 849 | 278 | 0.520 | 10 | 9519 | 9526 | 1175 | 813 | 10 |
| loongarch64 | 4 | round | 670 | 256 | 0.968 | 0 | 0 | 0 | 0 | 1250 | 11 |
| loongarch64 | 4 | hint | 657 | 239 | 0.991 | 16 | 10395 | 10402 | 1272 | 1293 | 8 |
| loongarch64 | 8 | round | 692 | 270 | 0.938 | 0 | 0 | 0 | 0 | 1258 | 7 |
| loongarch64 | 8 | hint | 693 | 300 | 0.967 | 9 | 9738 | 9733 | 1190 | 1223 | 5 |

The default remains round. The experiment tested whether a newly
resumed thread should receive one preference before another ordinary
turn. At four and eight CPUs the scheduler often had no other runnable
candidate to bypass. The hint adds a shared atomic update per claim
even when it does not change a decision. At two CPUs, some waves still
concentrated the first half of lock acquisitions on two workers.
These runs do not establish a consistent fairness benefit.

The default avoids hint-mask probes and updates. Inspection of the
AMD64 release kernel confirmed that the round branch skips the hint
mask's locked retirement, publication and claim instructions. Both
branches still use the original ready-bit compare-exchange. No new
preemption interrupts were introduced. A per-CPU queue or preempting
a running peer would change the ownership or communication costs and
would require its own controlled measurement.
