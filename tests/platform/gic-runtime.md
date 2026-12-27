# AArch64 GICv3 block I/O on QEMU virt

The development run in [gic-runtime.json](gic-runtime.json) used QEMU 11.2.0
TCG, Cortex-A72, GICv3, ACPI off, EDK II and 2048 MiB. Each guest received
a fresh copy of the same Alpine ext4 disk. The ESP remained read-only.
The probe writes and syncs twice, then verifies the final page. The host checks
the final 4096 bytes independently through debugfs and runs e2fsck -fn.

## Reproduce

Use the normal development image prerequisites, a disposable checkout,
mtools, e2fsprogs, the Alpine probe sysroot and its base.ext4. Set OUT
to a new absolute scratch directory. Build the positive image first.
The second build is a test fixture. Its loader deliberately omits the
VirtIO interrupt descriptors and preserves CPU topology, timers and MMIO.
Only the EFI binary from this build replaces the loader in a scratch copy
of the first image. No production image or externally supplied disk is
modified.

```sh
mkdir -p "$OUT"
./glenda --offline image --config aarch64-linux --dev-slice --image-dir "$OUT/normal"
(
  set -eu
  f=boot/loader/src/platform/tree.rs
  cp "$f" "$OUT/original-tree.rs"
  trap 'cp "$OUT/original-tree.rs" "$f"' EXIT
  sed -i '/^fn irq(n: FdtNode/a\    if isa == Isa::Arm64 { return Ok(0); } // test fixture: firmware supplies no VirtIO SPI' "$f"
  ./glenda --offline image --config aarch64-linux --dev-slice --image-dir "$OUT/absent"
)
python3 -B tests/platform/plic_runtime.py --arch aarch64 \
  --image "$OUT/normal/glenda.img" --legacy-loader "$OUT/absent/BOOTAA64.EFI" \
  --min-free 6144 --report "$OUT/report"
python3 -B tests/platform/plic_runtime.py --replay "$OUT/report"
python3 -B tests/platform/gic_negative.py "$OUT/report"
```

Replay uses the original probe, logs, disk readbacks and fsck transcripts.
The checked-in digest summary alone cannot reproduce those files. The
negative checker mutates private copies and exercises the parser itself
before digest comparison. The existing RV64 invocation and reports use
the default architecture.

## Observations

| CPUs | Preload CPU | Runtime | Tickets | Vectors | WFI | Runtime root bytes erased |
| ---: | ---: | --- | ---: | ---: | ---: | ---: |
| 1 | 0 | local | 33 | 33 | 33 | 45056 |
| 2 | poll | local | 33 | 33 | 24 | 90112 |
| 4 | 3 | auto | 33 | 33 | 27 | 180224 |
| 8 | 7 | local | 33 | 33 | 26 | 360448 |

Each active runtime had 2 reads, 20 writes and 11 flushes. The 2-CPU
run placed 31 commands on CPU 1 and the final 2 on CPU 0 after user
retirement. Scheduling can change the distribution. Each selected
preload processed 64 chains in 8 kicks with 8 real SPI vectors and
retired its own 45056 bytes of page tables before journal replay.
WFI counts vary when the interrupt is already pending.

The additional 2-CPU cases cover preload alone on CPU 1, explicit polling,
missing SPI with explicit auto fallback, strict rejection of a missing
SPI, an unavailable preload CPU, duplicate CPU selection and an invalid
runtime mode. Rejections precede the first root read. No operation
switches to polling once the driver has accepted a split submission.

## Scope and choices

Preload uses polling by default. The independent controls are
`glenda.blk.irq=1` with optional `glenda.blk.cpu=N` for preload and
`glenda.blk.runtime=poll`, `local`, `auto` (default), `worker` or `async` for the runtime. The service worker
uses its own MPIDR. The SPI is routed to a single CPU per operation.
A pre-mount AP receives the loan through release/acquire and SEV/WFE,
then restores its original root and stack before returning the loan.
The runtime keeps the existing serialized driver queue, split submit and
collect operations, and actual journal barriers. These results establish
interrupt delivery and disk semantics, without claiming throughput gains.

The IRQ root maps the kernel image, diagnostic UART, granted GICD and the
page containing VirtIO block status and acknowledgement registers.
The service root excludes GICD. On this machine 512-byte block, net and
RNG transports share a 4096-byte hardware page. The trusted handler
accesses only offsets 0x60 and 0x64 in the block grant. Hardware provides
no subpage isolation here. The controller is managed by trusted kernel
code. This test gives no independent DMA or untrusted-driver isolation
guarantee. It covers the validated EL1 rising-edge SPI path only. Board
firmware, physical GICs, hot removal, shared lines and live resizing
remain unverified.
