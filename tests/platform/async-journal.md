# Ordered mounted checkpoint on RV64 and AArch64

The explicit `glenda.blk.runtime=async` mode uses the existing serialized
storage grant. Only FLUSH can outlive the service call. The driver worker
borrows the generation, queue, dedicated control word and BLK stack. No
pointer to a suspended Go frame or caller buffer survives. Reads and writes
finish before their caller returns. Handing off those transfers would
require lifetime tracking for their data pages and is outside this mode.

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
