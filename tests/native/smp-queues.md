# Native sender policy in QEMU TCG

See [smp.md](smp.md#caller-side-queue-comparison) for execution, the exact
workload and log replay. The experiment used an isolated 4dce3ce checkout
with the IPI, Native SMP and queue series applied. Each row compares gate
followed by local in the table. The actual launch order alternated by core
count. Each pair used one image. The per-ISA JSON files identify the image,
kernel FatELF, source and raw serial log by SHA-256. They store a portable
summary. Raw logs and full replay reports remain outside the tree.

## Four independent callers

Each cell contains gate / local. Primary and mixed show completed identities
per guest second. Each is 3072 identities divided by the sum of that mode's
two wave durations. The last column counts observed pairs of overlapping
local submissions. Each CPU keeps at most its first witness. Pairs can be
reciprocal. Service entries include barrier and lifecycle calls. They count
visits to the shared service gate, including visits unrelated to identity.

| ISA | CPUs | Primary | Mixed | Service entries | Witnesses |
|---|---:|---:|---:|---:|---:|
| x86_64 | 2 | 26871 / 37152 | 30906 / 39159 | 3021 / 1173 | 1 |
| x86_64 | 4 | 25894 / 51159 | 25585 / 59815 | 3129 / 1242 | 3 |
| x86_64 | 8 | 24579 / 46782 | 28057 / 51441 | 3127 / 1233 | 4 |
| aarch64 | 2 | 22084 / 28936 | 23771 / 32960 | 3025 / 1177 | 1 |
| aarch64 | 4 | 17564 / 38303 | 22140 / 41011 | 3665 / 1247 | 3 |
| aarch64 | 8 | 21478 / 37084 | 23959 / 40374 | 3201 / 1308 | 4 |
| riscv64 | 2 | 22565 / 28811 | 23077 / 29887 | 3037 / 1142 | 1 |
| riscv64 | 4 | 22007 / 31035 | 19471 / 32852 | 3379 / 1236 | 4 |
| riscv64 | 8 | 23440 / 43308 | 24337 / 46460 | 3109 / 1251 | 4 |
| loongarch64 | 2 | 15164 / 21436 | 16048 / 22823 | 3021 / 1177 | 1 |
| loongarch64 | 4 | 12078 / 32467 | 12229 / 35496 | 3553 / 1247 | 4 |
| loongarch64 | 8 | 11880 / 30306 | 9566 / 29601 | 4277 / 1264 | 5 |

Pre-admission fallback ranged from 1.72% to 6.89% of eligible
attempts. Each thread completed the same number of operations. For each
wave we computed Jain's index on the four individual rates, using
(sum of rates)² / (4 × sum of squares). The lowest local index across all
waves was 0.994255. This measures dispersion of completion rates for fixed
work. It does not bound starvation or lock acquisition delay. Tick values
in the summaries use the corresponding guest hz. Aggregate CPU wait time
can exceed elapsed wall time.

## Ordinary pthread control

These AMD64 samples exercise mutex and condition-variable contention.
The first sweep and two follow-up sweeps are shown separately. The first
follow-up reversed the launch order at each CPU count. Both follow-ups
used a rebuilt image with identical SHA-256 to the first. The control JSON
also includes an independent
1/2/4/8 CPU queue run with the policy argument omitted.

The final column shows the lower of two Jain indices on each worker's
share of the first 64 acquisitions in a round. Unlike the fixed-work
metric above, this is sensitive to front-loading lock ownership.

| Sweep | CPUs | Locks/s | Condition turns/s | First-half Jain |
|---|---:|---:|---:|---:|
| 1 | 2 | 1341.55 / 1586.23 | 465.58 / 566.94 | 0.603062 / 0.5 |
| 1 | 4 | 1211.9 / 1413.64 | 445.18 / 398.27 | 0.912656 / 0.857621 |
| 1 | 8 | 1082.63 / 1438.29 | 405.76 / 410.04 | 0.937729 / 0.893543 |
| 2 | 2 | 1459.27 / 1421.25 | 417.24 / 406.79 | 0.5 / 0.5 |
| 2 | 4 | 609.79 / 1353.09 | 141.94 / 454.41 | 0.915921 / 0.7793 |
| 2 | 8 | 1034.08 / 1410.15 | 383.47 / 455.19 | 0.980843 / 0.884283 |
| 3 | 2 | 1167.38 / 1453.55 | 324.14 / 478.41 | 0.645649 / 0.5 |
| 3 | 4 | 1054.94 / 1324.23 | 421.31 / 532.81 | 0.866328 / 0.922523 |
| 3 | 8 | 985.91 / 1445.01 | 380.15 / 455.25 | 0.964218 / 0.969697 |

The initial two-CPU local run showed 0.500 in both rounds. Four-CPU turn
throughput fell from 445.18 to 398.27 per second in that sweep. Reversing
the order also produced a 0.500 index under gate at two CPUs. Four-CPU
turn throughput then favored local. There is substantial variation.

All 5026 local admissions in the initial four-CPU contention run returned
to serialized service. The ordinary one-request SDK path queues work on
every submit and drains fully on every ACK. Delivery and signal-return
checks still run on each drained ACK. The ring probe also exercises partial
ACKs, notifications and stale cancellations, which can return directly.
This explains why its avoided visits do not generalize to every RPC. Keep gate
as the default. The targeted throughput measurements are single samples
under host contention, and the local path still has a shared process
try-lock for executable-PC validation. Neither throughput nor a fairness
improvement is guaranteed for a general workload.

## Design choices and limits

* The Rust Client in `runtime/native/src/ipc.rs` permits one outstanding
  request per thread. The explicit full-ring probe uses the existing raw
  Invoke path. In `runtime/native/musl/platform.c`, ordinary `__g_rpc` calls
  pass record=0. The serial CAS belongs to recorded lifecycle operations
  and was left intact.
* The per-thread SDK cursor, channel budget and send space were already
  partitioned. Moving authorization into a cache would introduce a new
  invalidation path. Each submitted SQE still uses the ordinary lookup.
* A post-commit service receipt preserves the accepted prefix on stale,
  malformed and full-queue returns. Restarting the syscall after losing
  the service lock could consume changed user memory. Splitting receiver
  state across workers would also require independent service ownership
  and blocking semantics.
* The stale-cancel guest check targets completed cookies. The core IPC
  tests separately exercise live cancellation and 120 orders of take,
  reply, abort, shutdown and cancel. The guest does not race two senders
  on the same SQ. Sibling threads keep separate endpoint windows. The
  shared process service still runs under the service gate.
* Batch and queue ran on four ISAs. Route, denied grant, owner lifecycle,
  pthread controls and omitted-policy checks ran on AMD64. Kernel checks
  used `cargo test --offline -p glenda-core --lib ipc::`. These are emulated
  measurements and do not establish hardware latency or isolation.
