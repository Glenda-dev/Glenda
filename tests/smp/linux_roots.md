# Four-way Linux threads with the default block policy

Use a universal boot image with IRQ support for all four architectures
and the existing `target/alpine/ARCH` and `target/debian/portable/ARCH`
fixtures. The two output directories must be new.

```sh
python3 -B tests/smp/linux_roots.py --image "$image" --report "$static"
python3 -B tests/smp/linux_roots.py --image "$image" --glibc --report "$dynamic"
python3 -B tests/smp/test_linux_roots.py
for out in "$static" "$dynamic"; do
  python3 -B tests/smp/linux_roots.py --replay "$out" | cmp - "$out/summary.json"
  python3 -B tests/smp/test_linux_roots.py --replay "$out"
done
```

One round runs eight static boots or four dynamic boots in sequence.
Use `--arch`, `--distro`, `--rounds` and `--min-free` (MiB) to adjust
coverage and host memory headroom. All runs have four vCPUs. Only
`init=/threads glenda.log=audit` is supplied on the kernel command line.
The runner copies the root, installs the executable and checks its bytes.
It verifies the unmounted copy with read-only e2fsck and retains the
serial and fsck logs, executable, hashes and per-CPU measurements.

Both modes use `threads.c`. Eight pthreads check TLS, CPU state, 384
visits and a fixed sum. A shared interval for four distinct running
threads, nonzero CPU time and conserved scheduler receipts are required.
The program does not modify files. The sole runtime block request is
the final flush after CPU retirement. This checks default async selection
and teardown. Use `tests/platform/automatic.py --implicit` for background
journal and writeback progress.

Static mode runs the same musl executable on both roots. Dynamic mode
extracts only the Debian loader and libc for linking, using the matching
Alpine probe sysroot for declarations. It installs no libraries. The
program interpreter and search path point to the original Debian
multiarch directory. Build-time checks require versioned glibc imports
for pthread creation and joining. The guest also reports its actual
glibc version before starting the workload. The LoongArch fixture uses
Debian forky and the other three use Debian 13.
