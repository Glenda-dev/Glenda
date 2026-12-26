# Isolated RXE RNIC fixture

The standalone fixture runs three unmodified Linux 6.18 kernels under x86-64 QEMU TCG. Each VM owns one init_net, one veth pair and bridge, one virtio-net interface, one RXE device and one userspace NIC process. A QEMU hub forwards Ethernet over three inherited Unix socket pairs. No host NIC, TCP listener, IP forwarding, host namespace or host RDMA configuration is used. The extra Linux VMs are necessary because Linux 6.18 drivers/infiniband/sw/rxe/rxe_net.c selects init_net for its sockets and IPv4 routes.

Run in a private temporary directory on the Linux host. The build requires x86-64 GCC, Linux build tools, iproute2, rdma-core headers and shared libraries, cpio and QEMU. initrd.sh uses the native Arch Linux locations of the installed RXE provider and driver file. Give linux.sh an unmodified Linux 6.18 source tree as used by tests/virtualization/vm1/linux.sh.

```sh
work=$(mktemp -d /tmp/rnic.XXXXXXXX)
bash tests/cluster/rnic/linux.sh "$linux_source" "$work/linux"
bash tests/cluster/rnic/initrd.sh "$work"
python3 -B tests/cluster/rnic/check.py "$work"
```

Use a fresh directory per run. Reuse the linux directory and initrd by symlink when testing unchanged binaries. The test creates one 512 MiB RAM file per node. Each process locks one 2 MiB hugetlb page and verifies all 512 constituent PFNs. The fixture checks the RNIC1 header at the reported RAM file offset. Every registered payload, receive and bulk buffer resides inside that page. Registration failure is an error, with no private-buffer fallback. The RAM files are private VM state and must be discarded after all clients stop. Keep only redacted diagnostics, configuration, hashes, interface counters and report.json for evidence.

The standalone check supplies synthetic 32-byte CM data and exercises six RC pairs. It checks actual local and destination QP numbers, denial before ARM, both directions of SEND/RECV, WRITE and READ, byte boundaries and completion counts. On link loss it requires a send failure. It stops A and checks the existing B–C pair again. This check exercises the device independently of TLS, Portal authorization or migration. It establishes no hardware coherence, physical NIC isolation or timing claim.

## Glenda integration

Use fabric.Fabric(output) from this directory as a context manager. The regions property is indexed by nodes 1, 2, 3. Values include path, offset, size and pid. The outer launcher in tests/cluster/fabric.py accepts these verified exports and a distinct 256 MiB app file. Deployment.install writes the node-specific signed-root inputs. Deployment.qemu supplies the matching ivshmem-plain arguments. Slot 8 is the NIC page. Only A and B have slot 9. Destroy client mappings before releasing backend files. The hub and other nodes stay online across Fabric.stop(1).

The only permissible plaintext path is an explicitly approved isolated test deployment. The Glenda Portal performs TLS, HELLO, READY, credit accounting and application authorization. The proxy only manages RDMA CM and verbs. Each lane uses an independent PD and RC QP. A smaller node connects to the larger node on 10.87.1.node, destination port 18000 + 2 × smaller node + lane. Control QPs prepost three receives and business QPs prepost two before CM establishment. Each lane owns a local-write MR inside the unused loopback portion of its RNIC page. The device publishes a completed SEND/RECV frame into that lane’s visible RX slot before reporting success. REPOST returns exactly the consumed receive buffer. This staging copy is counted as SEND/RECV. Authorized one-sided READ and WRITE access their registered bulk extents directly. The binding is exchanged in CM private data and cleared from the command slot. The Glenda side compares the two local and remote QP numbers on the corresponding TLS channel, then issues ARM. A new CM association requires new TLS authorization. A local CLOSE destroys the QP before deregistering memory. The peer must also close.

## RNIC1 BAR2 layout

All words use little-endian u64 except the raw 32-byte binding. Word 0 is 0x3143494e52, word 1 the local node, word 2 the length 0x200000. For each other peer, i = (peer − 1) × 2 + lane. Lane 0 is control and 1 is data. The local node's slots are unused. The command page starts at 0x1000 + 4096 × i. The data area starts at B = 0x20000 + 0x50000 × i. TX and RX are each 64 KiB at B and B + 0x10000. Bulk is 192 KiB at B + 0x20000. No remote registration includes the control page or a frame buffer.

| Command words | Meaning |
| --- | --- |
| 0, 1 | submit and completion sequences |
| 2, 3 | signed status (0 or negative errno), operation |
| 4, 5 | length, local offset relative to bulk |
| 6, 7 | remote RDMA address, rkey |
| 8, 9 | actual local and remote QP numbers |
| 10, 11 | resulting Window address, rkey |
| 12–15 | this lane's CM private data |
| 16–19 | successful SEND, RECV, WRITE, READ counts |

A single owner serializes commands on each lane. Write inputs and release-store submit, starting at 1 and increasing by 1. Acquire-load done until it equals submit before inspecting status or reusing the slot. A timeout does not permit overwriting an outstanding command. Keep TX stable between POST_SEND and successful POLL_SEND. Copy RX before REPOST. A driver with software receive queues must reserve them before advertising credits.

| Operation | Semantics |
| --- | --- |
| 1 CONNECT | Both ends submit with private data. CM validates address, device and binding. |
| 2 ARM | Only after authenticated READY. |
| 3 SEND | Synchronous TX for a serialized test, use 12/13 for duplex traffic. |
| 4 RECV | Poll, −11 when empty, success updates length. |
| 5 REG_WRITE, 6 REG_READ | Grant one direction over one exact bulk range. Only one live registration per lane. |
| 7 DEREG | Invalidate the remote registration before range reuse. |
| 8 WRITE, 9 READ | Synchronous local offset and remote Window operation. |
| 10 CLOSE | Tear down the association and reset the lane. |
| 11 REPOST | Return the consumed RX slot to the RQ. |
| 12 POST_SEND, 13 POLL_SEND | Queue a single TX, then poll for completion. −11 means outstanding. |
| 14 ARM_NOTICE | Opt in to per-lane RCQ1 completion delivery after READY. Available only with BAR header word 3 equal to 0x31514352. |

With RCQ1 active, command-page offset 256 holds six little-endian u64
fields in order. They are RX sequence, guest acknowledgement, TX sequence,
device error, one-based receive slot, and received length. ARM_NOTICE
initializes them before completing. The guest still posts SEND with 12.
The device publishes TX only after an actual successful send completion.
The registered receive rings occupy the two unused local peer data slots.
In peer order, each remote gets three control and two business slots of
65536 bytes. The guest computes that range independently. It checks sequence,
slot and length, copies the payload and acknowledges the sequence with
release ordering. The device waits for the matching acknowledgement before
reposting. No caller pointer is exported. An error, skipped sequence or
invalid completion prevents reuse. Commands 3, 4, 11 and 13 remain available
under the legacy ARM mode and cannot be mixed with ARM_NOTICE.

The adapter test `TestFabric` in `services/network/portal/rnic` uses
`GLENDA_RNIC_WINDOWS` pointing at the private `windows.json` of a running
fixture. It exercises mutually authenticated Portal and transfers in both
directions. The standalone Python test continues to use legacy ARM.
