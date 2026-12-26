# Member and service integration

The server runs in each guest. The local system service owns one
[Raft member](../cluster) and one independently stable store. Portal owns the
authenticated lanes. Each service separately owns its application state.

## Deployment

1. Pass the same trusted cluster ID and versioned membership manifest to all
   nodes. `Three` selects node numbers 1, 2, 3 and DNS names
   `node{1,2,3}.glenda.test`. Each leaf certificate must match its identity.
   Include `ManifestName(m)` as an additional DNS SAN and set
   `RequireManifest` to bind the signed deployment to the canonical manifest.
   A leaf containing that SAN always requires it on its peers. If neither end
   includes a manifest name and enforcement is disabled, legacy deployments
   rely on the administrator to verify equality before provisioning.
2. Provide a separate `cluster.Disk` per node. `Save` replaces one entire
   generation and must force it to stable storage before returning. A storage
   error stops the member. Set `Fresh` only for a newly authorized deployment.
   Recovery refuses an empty or corrupt disk and replays committed entries
   beyond the last validated GCV1 snapshot.
3. Supply cancellation-aware Dial and Accept callbacks. The smaller node
   dials. Recovery uses the control lane alone. After startup registration
   and safe majority confirmation, the next association opens both lanes.
   Profile 1 also needs a trusted `portal.RCDevice`. Recovery always uses
   profile 0. A transport ACK does not count as a vote.
4. Register the service handlers via `Config.Business`, then call `Open`
   and attach each local endpoint. Serialize access to each service's own
   state. Keep its independent journal separate from the Raft store. Refer
   to [the control package](../../control), [remote block service](../../../storage/remote)
   and [TCP service](../../../network/network/stream).
5. `WaitReady` accepts the current unexpired confirmation. `WaitFresh`
   waits for one initiated after the call while keeping the old qualification
   usable until expiry. Both require the current boot and eligibility.
   Check `Status.Normal` and `Association(id).Peer()` for the intended
   participant before initiating business. Call `Invalidate` on suspend
   or loss of the time base. Every request expires at send time plus three
   seconds, independently of reply time. A partition never proves a drain.

The low-level cluster API supports operator-approved staging, membership
changes, learner catch-up and permanent retirement. This three-node adapter
uses the manifest supplied to Open for its connections. Deploy a matching
transport configuration and fresh certificate set before using a changed
manifest. Dynamic certificate distribution is outside this adapter.

## Host verification

Run from the workspace root with Go 1.26. The host harness creates independent
in-process nodes using mutually authenticated TLS over memory streams. The
TCP client uses a local loopback socket. Tests do not vote on behalf of any
guest. The remote tests require mkfs.ext4, e2fsck and debugfs, and temporary
space for the disk images.

```sh
go test -race -count=1 ./services/management/system/cluster ./services/management/system/node ./services/management/control ./services/storage/remote ./services/network/network/stream
go test -race -run TestCombinedWithdrawal -v ./services/storage/remote
go test -run 'TestDecisionCuts|TestRevoke|TestEvacuation' -v ./services/management/control
```

`TestCombinedWithdrawal` verifies the same socket before and after loss of
A, a new connection, ext4 writes by different authorized generations, and
an intentionally incomplete inventory that blocks the first review. The
client reads the second response on its original connection. The test
validates the final device bytes independently using e2fsck and debugfs.

These are host functional checks. They do not establish physical RDMA,
hardware persistence, the Linux Persona, Nginx, or migration of arbitrary
open file state. Guest execution must be verified independently.

## Guest partition probe

[partition.go](../../../../tests/cluster/guest/partition.go) runs a
three-node ring after the wire vectors. Every participant fills 16 data
credits, verifies each pending operation with CHECK, and expects the next
operation to fail with ErrCredit. The control lane then carries a member
read, a branch close, cancellation, completion and original-operation
queries. A session identifier from the closed association must fail on
the new association.

For profile 0, disconnect the three TAP links after all nodes report
`armed`. Restore them after all report `expired`. For profile 1, leave
the control TCP network connected, disable all RC links and restore
them after three `rc-lost` reports. Each report requires a new authenticated
TLS recovery handshake on both links. Recovery traffic can continue to
confirm a majority in this profile. In both cases require three `recovered`
reports with the original boots, two replacement associations per node
and a fresh quorum read.

Admission stages 1, 2 and 3 sample the initial, expired and recovered
majority respectively. Stage 4 additionally samples the interval between
a failed link and expiry if the local confirmation still holds. The
admission probes use isolated memory-backed journals for preparation
only. They cannot activate resources or demonstrate crash recovery.
