# Ordered mounted checkpoint on RV64 and AArch64

The explicit `glenda.blk.runtime=async` mode without optional write flags uses the existing serialized
storage grant. Only FLUSH can outlive the service call. The driver worker
borrows the generation, queue, dedicated control word and BLK stack. No
pointer to a suspended Go frame or caller buffer survives. Reads and writes
finish before their caller returns. Handing off those transfers would
require lifetime tracking for their data pages. The [automatic policy](automatic.md) also
enables tracked journal writes and frozen data writeback on stable multi-CPU
domains with suitable IRQ routes. Its admission rules differ from this control.

A dirty mounted checkpoint keeps one address-free cursor in storage. Each
positive receipt suspends the syscall. The next group starts after the
previous receipt succeeds.

| Group | Writes before FLUSH | State after success |
| --- | --- | --- |
| 1 | Recovery bit on the old superblock if needed, staged log including a zero commit slot | Safe to publish the log |
| 2 | Journal start | Safe to write the commit |
| 3 | Commit record | Announce COMMIT and restore the desired resident superblock |
| 4 | Coalesced home ranges | Safe to retire the log |
| 5 | Next sequence and an empty journal | Clear resident recovery flag and dirty marks |

Unmount persists the clean superblock separately. Keeping the original
barriers preserves crash recovery. Coalescing barriers would change which
partial transactions can be visible. Allocating a second volume snapshot
to allow simultaneous filesystem access would require reconciling dirty
bitmaps and free-space counts. Instead, an ext4 operation, raw volume read,
another checkpoint or issuer exit joins the outstanding FLUSH and finishes
the remaining groups synchronously. A worker running independent services
can keep making progress. With another runnable candidate the scheduler
checks readiness and yields when the same ticket remains pending. With no
other candidate the issuer joins directly.

A failed transfer freezes the mounted window. The caller receives the
device error and shutdown reports the failed checkpoint. Never retry an
uncertain transfer. Cancellation joins before the slot is retired and
outside the context and VM locks because storage borrows context identity.
An error during cancellation remains visible even after the issuer exits.

## Reproduce

Use a release Linux image matching the architecture and a clean Alpine
base with its probe sysroot. Both tests operate on private disk copies.
Pass `--arch aarch64` and the corresponding image for ARM.

```sh
go test ./services/storage/... ./services/persona/linux/guest
python3 tests/platform/plic_journal.py --image "$image" --report "$out/journal"
python3 tests/platform/plic_journal.py --replay "$out/journal"
python3 tests/platform/plic_error.py --image "$image" --report "$out/errors"
python3 tests/platform/plic_error.py --replay "$out/errors"
```

The native transcript hashes cover the legacy writer's requests, payloads
and final headers, including multi-descriptor logs and sequence wrap.
The native completion tests reject stale and duplicate receipts and inject
failure at every barrier. QEMU checks peer progress before collection,
a dependent read, exit_group, a missing FLUSH feature and a writeback
error on the first barrier. An IO_RESUME peer count measures service turns
while a receipt is outstanding. Its overlap counter samples actual worker
ownership and can be zero when the device finishes early. Neither metric
alone establishes a throughput improvement.

## Concurrent completion delivery

An issuer first checks the slot, TID and volume generation. A device
reservation becomes joinable when queued. No new reservation can replace
an active cursor. A dependent call may join a barrier and finish the
remaining groups. When that happens, the kernel moves the terminal
result into one slot in a fixed table and logs `IO_STORED`. The device
can then admit the next operation without waiting for the issuer to be
scheduled. Delivery by the original caller and cancellation during exit
both consume the result exactly once. The final drain checks the table,
the active cursor, the device generation and the worker mailbox.

The clean case of `plic_worker.py --async-flush` uses eight competing
threads. It reconciles all 48 calls with worker ownership, completion,
the stored result when present and the thread's return. The dirty case
writes a file twice and requires both five-stage chains in order. The
single CPU case completes locally. The worker comparison uses the same
multi-receipt service budget as the separate worker suite.
