# ARM64 Native service gate peaks

Two release builds measured the same static park and owner programs
under QEMU TCG. Both record the longest service visit on each CPU.
The second defers reader drain until after supervisor-only validation
in install, edit, fork and join. The first keeps the original ordering.
Each build booted the 1, 2, 4 and 8 CPU variants. Park also ran twice
more at two CPUs. The single CPU follows the serial path.

The table selects the longest hold across CPUs per boot. All durations
are guest microseconds. Drains counts successful first seals. Targets
counts observed active readers selected for an IPI. Total drain sums
all drain intervals. Dispatch is inside the longest hold. Its drain
interval is also inside the hold and can overlap dispatch. These times
are not additive. A short drain does not imply that the rest of the
visit was short or that readers could resume before the gate reopened.

| Order | Probe | CPUs | Drains | Targets | Total drain | Hold | Kind | Method | Handle/op | Dispatch | Visit drain |
|---|---|---:|---:|---:|---:|---:|---:|---|---|---:|---:|
| before | park | 2 | 33 | 1 | 1302.1 | 52445.7 | 1 | 0x510 | 6/1 | 52402.7 | 71.4 |
| before | park | 4 | 33 | 3 | 1892.0 | 94764.0 | 1 | 0x510 | 6/1 | 94712.9 | 72.7 |
| before | park | 8 | 33 | 3 | 1212.8 | 42616.3 | 1 | 0x510 | 3/5 | 117.3 | 12.7 |
| before | park | 2 | 33 | 4 | 1497.2 | 9848.6 | 1 | 0x510 | 5/2 | 9816.1 | 0.0 |
| before | park | 2 | 33 | 4 | 1281.2 | 24949.3 | 1 | 0x510 | 3/5 | 106.8 | 11.8 |
| before | owner | 2 | 161 | 13 | 2582.5 | 13459.1 | 1 | 0x510 | 1/1 | 11592.2 | 0.0 |
| before | owner | 4 | 161 | 21 | 2974.0 | 37988.6 | 1 | 0x510 | 6/1 | 37941.6 | 83.5 |
| before | owner | 8 | 161 | 18 | 3954.6 | 24615.5 | 1 | 0x510 | 6/1 | 24563.4 | 160.2 |
| after | park | 2 | 33 | 1 | 979.9 | 11370.8 | 1 | 0x510 | 1/1 | 9672.1 | 0.0 |
| after | park | 4 | 33 | 3 | 1022.1 | 9241.1 | 1 | 0x510 | 5/2 | 9209.5 | 0.0 |
| after | park | 8 | 33 | 1 | 1087.5 | 12859.9 | 1 | 0x510 | 3/5 | 108.0 | 15.7 |
| after | park | 2 | 33 | 3 | 1148.8 | 9063.9 | 1 | 0x510 | 5/2 | 9034.1 | 0.0 |
| after | park | 2 | 33 | 2 | 1764.2 | 28682.0 | 1 | 0x510 | 6/1 | 28642.1 | 69.7 |
| after | owner | 2 | 125 | 11 | 1888.9 | 17131.2 | 1 | 0x510 | 6/1 | 17103.5 | 84.1 |
| after | owner | 4 | 125 | 12 | 2850.4 | 11182.4 | 1 | 0x510 | 2/2 | 11150.9 | 10.6 |
| after | owner | 8 | 125 | 10 | 1983.2 | 9881.2 | 1 | 0x510 | 5/2 | 9850.4 | 0.0 |

Kind 1 handles a stopped user trap, 2 checks due work and 3 transfers
alarm responsibility. Method 0x510 submits, 0x511 acknowledges. The
handle/op pair identifies the last successful static service code in
the direct submission. It cannot isolate one operation within a batch.
Zero means no eligible recorded code. No user arguments or addresses
are recorded. The ARM64 JSON retains each CPU's own maximum, the count
of operations in that visit and evidence hashes.

## Interpretation

The earlier [park run](smp-alarms.md) had a 482 ms hold without
per-visit attribution. The instrumented runs cannot establish its
cause retroactively. In the first two- and four-CPU park runs the peak
was a submission to Memory.map (6/1). It spent under 0.1 ms draining
readers. Two later two-CPU runs peaked at Files.write (5/2) and at
termination (3/5) after dispatch. Synchronous calls and cleanup run
inside the gate. A parked condition or sleeping thread stores its
pending reply and releases the gate before waiting. Guest intervals
include possible host descheduling.

Validation uses arguments and kernel-owned metadata. Concurrent user
code cannot edit the ledger or a pinned thread's registration. Other
service callers cannot pass the same service gate between validation
and drain. The successful path still drains readers before touching
backing bytes or page tables. The owner probe rejects both protection
changes and unmapping of live stacks, and allows reclamation after exit.

At 2, 4 and 8 CPUs the owner probe performed 161 first seals before
and 125 afterwards. The 36 eliminated seals match 16 rejected protection
changes, 16 rejected unmaps of a live target and four rejected unmaps
during prepared-stack tests. All failures remained EBUSY. The park
control stayed at 33 first seals on every run. The two-CPU owner peak
increased from 13.46 to 17.13 ms despite fewer seals. This change
eliminates unnecessary synchronization without establishing a general
latency improvement.
