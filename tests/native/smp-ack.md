# Native drained ACK experiment

Follow the [test instructions](smp.md#checked-ack-and-signal-delivery)
to build and replay. This run used QEMU TCG, the isolated 4dce3ce checkout
with the IPI, Native SMP, queue and checked ACK patches, and signed static
Rootfs images. The measurements cover the guest implementation. Hardware
latency and isolation remain unverified.

The matrix contains 36 signal boots, 54 contention boots and eight
static SDK boots. Checked contention returned directly on 42,223 of
43,721 drained ACKs. The signal workload returned directly on 4,798 of
14,773 drained ACKs and observed 235 post-admission invalidations.
The missing-binding and direct-RPC controls are separate.

## Ordinary callers

Read the triples as gate / local / checked. Entries per request divide
the total service gate visits by completed business requests. Individual
runs include setup and teardown. The application executes a fixed count
of lock and condition turns, but the number of contention-related RPCs
varies. Locks and condition turns use guest operations per second.
Jain refers to the lower first-half index from the two mutex rounds.
AMD64 cells use medians across three sweeps, each with a rotated launch
order. Other ISAs have one sweep. The last column totals checked direct
ACKs over all drained local ACKs. It excludes pre-admission fallbacks.

| ISA | CPUs | Entries/request | Locks/s | Turns/s | Jain | Direct ACKs |
|---|---:|---:|---:|---:|---:|---:|
| x86_64 | 2 | 2.003 / 2.003 / 1.062 | 1378 / 977 / 1525 | 483 / 276 / 524 | 0.5 / 0.615 / 0.804 | 6916 of 7169 |
| x86_64 | 4 | 2.003 / 2.003 / 1.083 | 1305 / 1472 / 1629 | 401 / 378 / 447 | 0.972 / 0.889 / 0.933 | 7040 of 7278 |
| x86_64 | 8 | 2.003 / 2.003 / 1.072 | 1247 / 1196 / 1795 | 396 / 412 / 480 | 0.953 / 0.9 / 0.968 | 7066 of 7316 |
| aarch64 | 2 | 2.003 / 2.003 / 1.082 | 569 / 1167 / 1485 | 162 / 306 / 454 | 0.89 / 0.732 / 0.63 | 2148 of 2234 |
| aarch64 | 4 | 2.003 / 2.003 / 1.087 | 1260 / 1081 / 1605 | 552 / 457 / 383 | 0.861 / 0.858 / 0.886 | 2457 of 2543 |
| aarch64 | 8 | 2.003 / 2.003 / 1.096 | 831 / 1127 / 1105 | 152 / 560 / 289 | 0.905 / 0.875 / 0.95 | 2469 of 2550 |
| riscv64 | 2 | 2.003 / 2.003 / 1.057 | 1166 / 1019 / 1106 | 385 / 353 / 372 | 0.5 / 0.531 / 0.68 | 2310 of 2394 |
| riscv64 | 4 | 2.003 / 2.003 / 1.069 | 960 / 968 / 1260 | 402 / 334 / 385 | 0.977 / 0.846 / 0.939 | 2302 of 2388 |
| riscv64 | 8 | 2.003 / 2.003 / 1.071 | 994 / 1031 / 1293 | 305 / 275 / 305 | 0.95 / 0.732 / 0.952 | 2572 of 2655 |
| loongarch64 | 2 | 2.003 / 2.003 / 1.101 | 576 / 484 / 539 | 182 / 143 / 186 | 0.757 / 0.694 / 0.846 | 2337 of 2428 |
| loongarch64 | 4 | 2.003 / 2.003 / 1.13 | 585 / 841 / 1095 | 222 / 307 / 335 | 0.972 / 0.959 / 0.972 | 2178 of 2255 |
| loongarch64 | 8 | 2.003 / 2.003 / 1.103 | 311 / 344 / 592 | 115 / 134 / 217 | 0.975 / 0.933 / 0.934 | 2428 of 2511 |

The SDK normally issues one request and drains the channel on every ACK.
Local admission alone still enters service on both calls. Checked admission
can avoid the second visit. Dispatch for the request remains serialized.
Shared host scheduling and lock contention affect the measured rates.
The AMD64 eight-CPU checked turn rate fell to 178.46 in the last sweep,
despite a higher median. The four-CPU median Jain score was below gate.
Keep gate as the default. Measure the ordinary workload as well as queue
throughput before selecting another policy.

## Service gate cost

Submit (0x510) accounted for the longest service visit in all 18
ordinary gate boots. Each sample selects one hold across all CPUs.
The median per-boot ratio of total reader quiescence to total gate
hold was 0.29%.
The median ratio of aggregate wait to hold was
0.541. Multiple CPUs can wait at once.
These ratios do not assign aggregate cost to individual methods.

To isolate the cost of sender admission, compare checked against an
ACK-only variant that keeps Submit under the service gate. Retain the
same revision checks and receipt fallback. Count cumulative hold and
wait per method, then compare entries per request, p95 wait and first-half
fairness at fixed work with rotated launch order. A change in gate visits
alone cannot establish a throughput or latency improvement.

## Signal, cancellation and reuse

The checked test runs below use the standard libc entry. Each boot checks
eight generations on a single reusable slot, four cancellations, seven
rejected sends to retired TIDs, 104 directed deliveries, the pending set
and all eight joins. The changed count records cases in which the thread
had an initial proof but failed the post-publication check. Its committed
ACK was handed back for serialized signal processing.

| ISA | CPUs | Drained | Direct | Changed | Other serialized |
|---|---:|---:|---:|---:|---:|
| x86_64 | 2 | 1166 | 380 | 3 | 783 |
| x86_64 | 4 | 1233 | 368 | 36 | 829 |
| x86_64 | 8 | 1231 | 378 | 27 | 826 |
| aarch64 | 2 | 1282 | 421 | 27 | 834 |
| aarch64 | 4 | 1394 | 492 | 10 | 892 |
| aarch64 | 8 | 1299 | 456 | 34 | 809 |
| riscv64 | 2 | 1223 | 380 | 21 | 822 |
| riscv64 | 4 | 1252 | 408 | 17 | 827 |
| riscv64 | 8 | 1268 | 423 | 15 | 830 |
| loongarch64 | 2 | 1134 | 359 | 14 | 761 |
| loongarch64 | 4 | 1130 | 359 | 10 | 761 |
| loongarch64 | 8 | 1161 | 374 | 21 | 766 |

The companion static deployment test runs at one CPU with the default
path and four with checked admission. It verifies empty and blocked signal
sets, EFAULT on an inaccessible output address, two non-consuming queries
and one delivery after unblocking. The private build regenerated each
ISA's musl syscall header, rebuilt sigpending.lo and replaced this object
in its local static libc archive. Other archive members stayed unchanged.

The retained negative baseline is the first AMD64 four-CPU checked boot
of the same ack.c against the previous SDK. It exited with 128 at the
first pending-set check. The generated calls lacked rt_sigpending. As a
diagnostic control, the explicit unix.process signal_pending method 34
passed all nine AMD64 launches. The final runs use sigpending after
adding the binding. The baseline JSON lists these separate log hashes.

## Ordering and scope

* Sampling a process-wide empty flag alone could reuse a stale answer
  after unmask, handler return, a thread exit or slot reuse. The publishing
  path stamps a confirmed empty answer with logical TID and revision.
  Any process entry except delivery can invalidate every stamp. This is
  conservative for read-only process operations.
* The existing service gate excludes a second provider writer. A delivery
  query clears its target slot before invocation. A mutation opens an odd
  revision and publishes an even revision on return. An overlapping query
  cannot publish an odd or changed revision. Exhaustion disables reuse.
* The caller checks its own stopped thread and proves the same answer
  after publishing RX. Any uncertainty goes through the existing signal
  path with the committed receipt. Signal selection, restoration and
  cancellation stay with their existing owners. No lock-free service
  dispatch, pending-bit authority or new user ABI is introduced.

The per-ISA JSON files retain launch order, image, source, kernel and log
hashes, per-run metrics, waits and regressions. Aggregate service wait,
hold and local sender times are guest ticks at the recorded frequency.
The initial RISC-V four-CPU gate ACK capture stopped at kernel entry.
The recorded result uses a complete rerun of the same image. The
interrupted capture is excluded from the totals.
Full serial logs stay outside the repository. Replay the full run directory
to validate the log digests and exercise the negative checks.
