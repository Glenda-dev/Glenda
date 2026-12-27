# Automatic block IRQ policy

Use a universal Linux boot image with block MSI-X grants on both PCI
platforms and a second build from the same source without those grants.
The second image is used only for missing-grant cases. Supply Alpine
`ARCH/base.ext4` and `ARCH/probe-sysroot` under the roots directory.
Use an empty output location that does not yet exist.

```sh
python3 -B tests/platform/automatic.py --image "$granted" --default-image "$ordinary" \
  --roots target/alpine --report "$out" --min-free 7168
python3 -B tests/platform/automatic.py --replay "$out" | cmp - "$out/summary.json"
python3 -B tests/platform/test_automatic.py
python3 -B tests/platform/test_automatic.py --replay "$out"
```

The first command runs guests sequentially. The free memory threshold
is in MiB. Add `--arch riscv64 aarch64` to select just those two platforms.
They do not need `--default-image`. Replay and deletion tests run offline.

| Case | Boot CPUs | Session CPUs | Requested | Expected | Journal writes, writeback, refill |
|---|---:|---:|---|---|---|
| one | 1 | 1 | auto | local | 0,0,0 |
| four | 4 | 4 | auto | async | 1,1,1 |
| offline | 4 | 3 | auto | async | 1,1,1 |
| cycle | 4 | 4 | auto | local | 0,0,0 |
| commit-off | 4 | 4 | auto | async | 0,0,0 |
| poll | 4 | 4 | poll | poll | 0,0,0 |
| fallback on x86_64 and loongarch64 | 4 | 4 | auto | poll | 0,0,0 |

The 26 boots leave scheduler depth and completion batch at their defaults.
The eight-chain **disk preload** is distinct from scheduling. RISC-V and
Arm preload using IRQs even in the poll case. Their root IRQ retirement
is checked separately. Fallback must happen before any runtime ticket.
Only the missing-grant case may emit the context fallback marker.

Each boot uses a private copy of the root with the existing
`plic_runtime.c` probe. It writes 4096 bytes twice, synchronizes after
each write and verifies the final contents in the guest. The host saves
the serial log, independent debugfs readback and read-only e2fsck output.
The report binds them to source, executable, image and root digests.

Check both journal commits, the final unmount and eleven barriers. IRQ
runs additionally reconcile ticket owners, transfer order, CPU service
counts and teardown. CPU 0 may service the final two transfers after
session retirement even if statically excluded from the session. The
one-turn cycle requires a real close and restart. The async checks follow
both five-phase checkpoint chains through each continuation, selected
journal page and home extent. Disabling commit writes keeps the async
barriers. A single application thread can leave refill attempts at zero.
This test checks policy selection and persistence, without establishing
a throughput gain or independent progress of other user threads.

The unmodified probe can finish in 15 scheduling turns, before the
64-turn cycle warmup ends. For the cycle case only, the runner generates
a wrapper that first visits CPU 0, restores the full affinity and executes
128 yield and affinity checks. It then calls the unchanged storage probe.
The report retains both sources' provenance and both binary hashes.
Evacuation, restart and balanced control notifications must be visible
before accepting this case. The session must reopen before the first
commit. This tests I/O after restart, without assuming a transfer was
in flight during evacuation.
