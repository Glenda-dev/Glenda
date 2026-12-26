# Remote block service and planned handoff

The storage endpoint implements `glenda.storage.Block@1.2.0`. Its provider
uses a positional device with `ReadAt`, `WriteAt` and `Sync`. C owns block
execution and checks the current write session for every mutation. The
clients on A and B run go-diskfs to interpret ext4. The provider does not
interpret files or own a mount.

## Ownership and durability

* A receiver validates each BIND against the configured subject and
  methods. Each sid is tied to a specific association and current volume
  generation. The provider stages write input through Portal, registers
  admitted device work and finishes it before acknowledging a seal.
  Reads use a pending result and reverse mode-1 BULK before CHECK returns
  the output token. A transport or cancellation error is never an implicit
  retry of a mutating operation.
* Each participant has its own control disk. The exercise takes a complete
  256 MiB device on each node. Member records use 0–8 MiB, the single
  responsibility journal uses 8–16 MiB, and the local evacuation gate
  uses 16–20 MiB. The data volume on C occupies 32–256 MiB. The stable
  adapter invalidates an old inactive slot, forces the new payload, then
  forces the generation selector. It refuses unverified records.
* Methods 20–24 transfer one still-linked, preallocated 4096-byte regular
  file at `/handoff`. The service schema `glenda.ext4.OpenFile@1.0.0`
  contains a 72-byte record with magic GEO1, inode u32, shared offset u64,
  size u64, filesystem UUID and SHA-256 of the contents. The target
  validates inode, UUID, size and contents before activation. It restores
  the offset at activation. This schema deliberately omits
  deleted objects, aliases, locks, private mappings and dirty caches.
* The separate `handles` workload uses
  [glenda.ext4.OpenFile@2.0.0](../../fs/vfs/transfer.go). Its GEO2 header
  contains the magic, count and filesystem UUID in 24 bytes. Each of up
  to 192 sorted rows occupies 48 bytes and names the FD, the first FD for
  the same description, inode generation, unlink state, inode, offset
  and a lock range. Import validates the original inode and each alias.
  A renamed inode stays open alongside a new file at the old path. The
  last alias releases its lock and the final close of a deleted file
  frees the orphan. No cached page travels in the record. B first fetches
  the data page from C after A is gone. The paged block cache and JBD2
  path run in the native Go service. GEO1 is retained for its narrower
  single-file deployment.
* A forces its final write and stops modifying the file before sending
  the final snapshot. C advances volume generation 40 to 41 without a
  writer, rejects an actual old-session flush, verifies A's decision and
  records B as writer at generation 42. Mount generation advances separately
  from 7 to 8. B waits for a fresh majority read after A disconnects,
  writes at the restored offset, syncs, reopens and checks the contents.
* A lost method 24 response cannot restore A's old execution right. A
  independently queries B and checks the new authority on C before it
  reports `ready-to-stop volume-only`. Full service review is a separate
  operation. Include every deployed authority via `Exercise.Register`.
  CloseGate must synchronously reject new dependencies and Inventory must
  report every outstanding one with a monotone version. If evidence is
  missing return an error. The exercise uses methods 40–42 twice to check
  inventory stability before recording a local shutdown result.

## API and measurements

Compose `Exercise.Configure` with the other Portal handlers, open the
local member, then `Attach`. Use `OpenBlocks(ctx,readOnly)` for a bound
client. Close external A clients before the final transfer. The context
must remain live for the client lifetime. The service only exposes
read-only access to B before transfer. A deployment using a writable
filesystem must enforce single-cache ownership and quiesce all users of
the old mount before transferring it.

Run the local role with `Run(ctx)`. Keep the endpoint alive after C's
role returns. Review A separately after all relevant roles have handed
off their state. `Measurements` returns bounded caller-side samples with
peer, sid, Op, target generation, method, transfer mode, latency, reason
and outcome. The aggregate uses nearest-rank p50/p99 and reports effective
data bytes divided by successful data-call time. Staged bytes count payload
once per mode-1 transfer. They exclude protocol headers and internal
transport copies. Journal saves and forced syncs count only the
responsibility and gate stores on this node. An expected old-generation
denial appears among nonzero outcomes. A truncated trace reports its drop
count. See [integration tests](../../management/system/node/README.md).

## Read views for immutable content

Provision `Exercise.EnableReadView` on B and C before attaching the nodes.
B can then request `OpenReadView(ctx)` for a static asset tree. This selects
a distinct pre-authorized branch with only Block methods 1 and 2. The
ordinary `OpenBlocks` read-only session continues to observe live writes.
The two bindings cannot substitute for each other. A view reads the volume
as it existed at BIND. Use a live session for mutable directories and
unlinked open files.

C holds one generation ticket until UNBIND or transport teardown. A second
view is denied. Before a write or discard, C copies the original bytes of
each newly touched 4 KiB page under the device lock. If its 256-page budget
is exhausted, C rejects that mutation before device I/O. Delayed reads
can reconstruct the same view even after eviction on B. This is a bounded
in-memory snapshot, with no claim of survival after a provider restart.

B checks the current association, authorization, lifetime and context on
every read. It retains at most 256 pages per view and coalesces consecutive
misses up to the Block transfer limit. `CacheStats` reports hit and miss
bytes requested by ext4, physical bytes fetched, calls and evictions.
A closed client cannot serve a hit. The Nginx withdrawal closes B's old
view before C seals generation 40 and remounts with a fresh view after
generation 42. Incoming data still goes through the registered Portal
transfer and the application's F9 or F12 operation.
