# Q35 VT-d boot test

This test uses a single TCG CPU, one QEMU [EDU](https://www.qemu.org/docs/master/specs/edu.html)
function and one legacy [VT-d register model](https://github.com/qemu/qemu/blob/master/hw/i386/intel_iommu_internal.h).
The runner builds a disposable copy of the AMD64 base loader and kernel,
using the existing read-only boot disk and no data disk, host device, or
network interface. Nothing is installed in a production image. The test
ends before the first user task. A private, temporary CSpace contains the
test authority for EDU. No kind-5 grant is published to the boot directory
or passed to any runtime task. The CPU performing this test acquires no
runtime privilege.

Use the normal offline build tools, OVMF, QEMU with EDU and Intel IOMMU,
and a new report path. The recorded fixture uses QEMU 11.2.0. Earlier
implementations may describe broader scopes and are outside this profile.

```sh
work=$(mktemp -d)
python3 -B tests/platform/vtd/run.py --report "$work/live"
python3 -B tests/platform/vtd/run.py --replay "$work/live" | cmp - "$work/live/summary.json"
python3 -B tests/platform/vtd/negative.py "$work/live"
```

The loader validates ACPI checksums and extents, one 39-bit segment-zero
DRHD with explicit endpoint scopes, MCFG and the matching EFI PCI resource.
The three private pages expose the remapper, EDU configuration and its
first register page to the test kernel. The kernel checks TCG identity,
the requester and BAR, disabled bus mastering, address limits and
register capabilities. All tested IOVAs are also physical addresses of
private canary pages. The runner fixes EDU's mask to 32 bits.

With no other DMA clients active after firmware exit, the BSP installs a
private root with no present contexts. Each attachment maps a single 4 KiB
leaf for just the EDU requester. A 256-byte payload travels from a read-only
source through the EDU buffer to a writable page. Reusing the IOVA for
a different page and payload tests stale translations. The test checks
the entire destination, adjacent guards, old backing and source. No page
is returned to the allocator. The driver polls for idle, disables bus
mastering, withdraws the context and waits for global context invalidation
and IOTLB read/write drain before CPU reuse. On failure the VM terminates
without releasing the pinned allocation.

The [test adapter](bridge.rs) implements the same safe core `dma::Hardware`
interface used by `dma::Group`. Each payload crosses two independently
bound sessions, one in each direction. The test calls 0430 to attach, 0314
to synchronize, 0431 to start, 0432 to stop, 0314 to reclaim CPU access,
and 0433 to detach. For both asynchronous calls, Finish must fail with
AGAIN before the hardware poll and deliver success after completion.
The three faults inside each read-only session go through the bounded
fault queue. The test checks notification delivery, every field of the
80-byte 0435 response and 0436 termination before acknowledging the hardware
record. The default-deny checks run outside a binding and consume no
unrelated fault records. Neither reset nor fault retry is advertised.

[Recorded results](report.json) include two PCI slots, two rounds per slot
and nine acknowledged fault records per slot. The first and post-detach
writes lack a context. Each round starts with a write to the read-only
page and a write and read to the adjacent absent page. These checks require
the matching request ID, address, access direction, fault reason and
pending status, then a successful acknowledgment. The missing-EDU,
missing-DMAR and 48-bit profiles must remain inactive.

The checks exercise first accesses after invalidation. During development
a write after a successful read of the same read-only translation produced
no new pending fault in this model. The test makes no claim about event
delivery for cached translations. It does not establish physical device
isolation, interrupt remapping, independent reset, hotplug, recovery,
or permission to assign devices to untrusted clients.
