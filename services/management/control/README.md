# CONTROL service library

This is a shared codec and a collection of independent service-owned state
machines. Each service opens its own disk area. There is no shared commit
point, centralized object map or background consensus group for resources.

## Local contracts

* Pass `Dispatch` a verified Portal peer and the original internal operation
  ID. The body is the little-endian command after Portal decoding.
  The endpoint checks method layout, object and generation. `Local.Authorize`
  must additionally verify the actual caller's role, rights, object,
  dependencies and evidence scope on every call.
* The owning service must serialize operations, including admission and
  gate closure, on its local loop. `Local.Admit` checks current peer boots,
  new-work eligibility and dependency registration. Existing work, recovery
  and completion must retain access to authorized cleanup paths when a
  majority confirmation expires. Callbacks may not reenter their owner.
* The local stable store expects whole-generation atomic replacement.
  Returned success means both data and selection metadata are durable.
  Opening with a missing or mismatched record fails outside explicit
  initialization. After an ambiguous failure the instance refuses new
  transitions until reopened from stable storage. The implementation keeps
  the full operation history. If the provisioned area fills, stop and
  reconcile the records before increasing its capacity. There is no timed
  eviction of outstanding operations.
* Resource authorities register both prepared and active paths, including
  physical aliases and isolation obligations. The deployment's Register,
  Prepared, Bound and Verify hooks must resolve real authorization,
  installation and hardware proof records. One proof covers only the
  exact old holder, range, access generation and path. A branch close
  covers all descendants. Directory hints are disposable.
* Domain records conserve assigned quotas independently of the provider's
  physical reservation inventory. Hold is forced before method 10.
  Received requires a matching authenticated receipt. An outstanding
  deduction remains unavailable. A single provider's method 12 does not
  release the execution permit. Consume requires proof of the complete plan.
* Owner and Volume enforce separate generations. The source durably decides
  before sending 23. The target's durable acceptance does not enable it.
  The caller verifies external readiness, complete restored state and
  authorization before activation. Volume.Begin must be called immediately
  before every actual mutation. Finish means the device operation is
  complete. Recover must drain or isolate every pre-restart device path.
* Gate.Close is represented by method 40. A gate is scoped to an exact
  source boot and remains closed. Track records prepared dependencies and
  CanActivate rechecks at publication. Census binds independent inventories
  to the closed gate. Review needs all expected peer reports, every page,
  a second confirmation of the same version and local completion evidence.
  The systems integrator supplies the deployed service set and verified
  absence evidence. Missing services do not count as empty inventories.

See the [node integration notes](../system/node/README.md) for test commands.
The [remote volume exercise](../../storage/remote/README.md) uses genuine
device I/O and a deliberately bounded file schema. In-process tests for
hardware evidence use explicit proof doubles and do not establish physical
CPU, DMA or RDMA isolation.

## Three-guest control interruption tests

The [cuts workload](../../../tests/cluster/guest/cuts.go) runs one
participant per guest. It reuses the membership identity, the existing
Portal CONTROL methods and BULK purpose 4. Operation serials start with
0x56. No host process issues a decision. Each guest uses independent
double-buffered service journals at 24–31 MiB of its approved control
disk. C verifies real 512-byte writes and reads in scratch space starting
at 31 MiB. The separate ext4 workload is unchanged.

* Select `--workload cuts --cold-only` for eight handoff boundaries.
  Each is run twice, once with the service write suppressed and once
  with a durable write whose return is lost. These are deterministic
  service-level failures. Each affected owner reopens its own disk,
  replays the command with its original Op and checks its local state.
  A must end settled, B active, C at generation 42. A stale mutation
  request must fail. The terminal audit checks all 16 injected failures.
* Without `--cold-only`, stop all three machines after the unique A
  decision and C's transition to no writer, before B accepts the
  decision. Restart using the same disks. The new boots must not gain
  the old authority. A remains decided, B prepared and C at generation
  41 with no writer. This intentionally stops short of automatic failover.
* Both paths reopen the quota records after source hold and destination
  acceptance, race for the last unit, restart the provider after method
  12 while withholding execution permission, and test duplicate release.
  The resource test closes a parent with a child still preparing, checks
  rejection of late activation and preserves an independent branch.
  Profile 0 checks a staged TLS transfer. Profile 1 additionally reports
  a registered, writable window before the original admitted RDMA WRITE.
  The branch must stay draining until SEAL, device permission revocation
  and consumption at C. No new transfer may use the closed branch.

The boot markers are `GLENDA:CUTS armed`, `paused`, `recovered` and
`complete`. A completion marker is emitted only after local audit.
