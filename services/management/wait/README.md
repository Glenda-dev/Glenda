# Migratable native waits

This is a Go library for existing unix-wait, communication, network and
event service adapters. The [optional IDL](../../../interfaces/wait) has
four protocols and ten ordinary B2 submissions. No new daemon is required.

## Binding

1. Resolve the authenticated caller, deduplicated operation epoch, private
   Port, authorized method, FD or mapping permissions, and original backing
   references locally. Supply the exact authorized control region and
   optional data region in Grant. Decode uses the 8-byte target followed
   by the 16-byte Op, then the values in the IDL. Never forward raw B2
   selectors, application addresses or a Go callback to another machine.
2. Grant.Check must authorize the decoded snapshot and actual backing
   generations. Include Channel.ValidateIO and sockaddr checks for I/O.
   Grant.Drain must confirm visibility and quiescence of independent writers
   before result publication. A failed drain isolates the grant.
3. Submit reserves one completion. A repeated operation returns its original
   ticket. Keep the ticket and immutable submission alive while work is
   pending. ErrAgain on a Step means continue on that ticket. Schedule the
   next step on a source change, cancellation request or timer. Use the
   same monotonic basis for relative deadlines, or the authorized absolute
   clock for mode 2. Expiry of a local Take has no effect on the business
   timer.
4. A word mapping needs a stable per-alias Mapping and a shared Backing.
   Load32 performs the authorized version-checked atomic load outside the
   queue mutex. Requeue uses a separate control Op. PairDriver invokes
   migration.Machine with authenticated 72/73 commands and seals the exact
   list. A missing reply leaves work pending. The local WordQueues
   implementation serializes the participating keys in one process. For
   separate owners, see [split queues](#split-queues).
5. Resolve pins the original open object for readiness. Supply epoll
   notifications with a source edge generation. Snapshot and RestoreEpoll
   retain extracted batches separately from long-lived interests. Channel
   models one provider-owned byte direction or message queue. Offer and
   Pop connect to a local service. Actual TCP state and signals such as
   SIGPIPE remain duties of the platform adapters.
6. Claim the private batch with Take. Save each item before Ack. A new
   session can redeliver only after Replace verifies the old path drained.
   Ticket.Hold and Route fit migration.Hooks for 70/71. The authority must
   verify the relevant coordinator decision in Hooks.Proof. Dispatch
   excludes movement during application writeback. CopyRead advances by
   the actual byte count reported by the mapper, including a partial fault.
7. Ticket.Snapshot, IOState, Save, Epoll.Snapshot and PipeState supply
   GMG1 records 9 through 13. The owner must freeze the service cut, retain
   referenced backing and transfer its own authority and Port receipt log.
   Ack alone does not release Memory. This library keeps receipts in memory
   for the lifetime of the service instance. It provides no independent
   crash-recovery database.

## Split queues

Install a migration.PairSession at each authority with the same approved
PairGrant. Its roster comes from the original event registrations, including
the business operation, waiter generation, stable identity, deadline and
comparison. Install PairLookup.Configure on both endpoints. Admission and
replay check the authenticated peer and both boot identities. The service
must keep the grant alive until both sides finish the decision. A new
branch for each pair and a distinct association-local sid identify the
private event adapter in PairDelivery.Configure.

Ticket.Requeue calls the source driver's 72 in unsigned key order and
compares once after both keys close. Y reserves inactive delivery references.
For a nonempty selection Y checks the sealed bytes against its independently
approved roster before acknowledging the transfer. The source retires the
prefix, records 73 and remains closed until the target confirms the same
decision. A lost response permits 7 and exact replay. Method 8 withdraws
the first key only after the second owner definitively refused preparation.
Closure of an association alone never withdraws a key.

The event service retains the original ticket on X. While moving, continue
the same cancellation or timeout through TransferredWordStep. Y orders
those intents with its own wakes and never writes into application memory.
If 73 aborts, continue WordStep on X, where earlier cancellations retain
their order relative to later wakes. The original Port keeps the sole
result reservation. A route held by 70 can receive its result but cannot
dispatch it until 71. The in-tree private WordReceipt adapter uses the
approved Y root, actor, partition and branch, with a single internal
idempotent call. Its 64 bytes hold the 48-byte waiter, requested outcome
and expected value as two little-endian u32s, then the original u64 time
argument. Only the event owner interprets the original clock. A successful
reply identifies a terminal outcome. Pending work returns retry status.
This leaves the public Word interface and CONTROL formats unchanged.

The three-node test installs a bounded known roster. It checks route
transfer while both keys are closed. Tests of CPU context movement live
in the separate move workloads. Moving an event service's authority still
requires a full service transfer.

## Verification

Run from the repository root.

```sh
go test -race -count=3 ./services/management/wait ./services/management/control/migration ./tests/cluster/pairtest
go test -run TestRouteCost -v -count=1 ./services/management/wait
```

TestRouteCost times local encoding, parsing, policy, receipt handling and
the dispatch hooks for 70 and 71. It uses 256 samples per scenario, one
or 100000 entries in the authorization table, a pending or settled wait,
and a reused or freshly opened control machine. Four encoded records total
496 bytes. It transfers no pages or network traffic. This is independent
of kernel safe points, execution migration and end-to-end guest latency.
