# Glenda guest A/B benchmarks

The [three-ISA file service measurements](../../docs/implementation/persona-performance.md)
include two isolated source changes, their replay commands and all 72 boot records.

The [network service experiment](../../docs/implementation/network-performance.md)
compares buffer copies across 96 boots and records the RV64 UDP regression.

The [three-round baseline](rounds.md) includes an independent replay of 585 samples
from nine boots, with host contention and per-round timings recorded separately.

Use a Linux host with the Alpine test fixtures, the matching probe sysroots, Clang/LLD,
LLVM readelf, e2fsprogs and the firmware/QEMU setup used by tests/alpine.
Each input directory must contain a universal `glenda.img` and its `boot.index`.
Choose a new output directory. Run from the repository root on a quiet host.

```sh
python3 tests/bench/compare.py \
  --before target/bench/baseline-image \
  --after target/image/glenda-alpine/release/universal \
  --output target/bench/comparison --repetitions 3 aarch64 riscv64
```

The runner compiles one musl PIE per ISA and boots serially in AB, BA, AB order
(A = before). Each boot gets fresh firmware variables and an independent copy
of the same Alpine fixture. The runner checks the QEMU version and launch
arguments, PIE, fixture and image hashes, and replays the measurements from
the serial log. Keep the output tree together. In `comparison.json`, each
`arches.<isa>.boots` entry points to a directory relative to the report and
lists file hashes relative to that directory. Each `bench.json` records five
samples per workload as [trial, operations, bytes per operation, elapsed ns].

For each workload, `ns_per_op` summarizes per-boot medians with their median,
minimum, maximum and ordered values. Payload rates (`mib_s`) use the same
summary over per-boot rates. Latency speedup divides before by after.
Throughput ratio divides after by before. Values above one mean improvement.
`geomean_speedup` weights the 13 latency ratios equally within each ISA.
`sleep_3_host_core_percent` separately measures QEMU process CPU time during
guest `sleep 3`, including shell overhead and emulator threads. It may exceed
100% of one host core. Results describe this QEMU TCG setup.

Each boot also reports the `enosys` counts recovered from its raw trace.
Older images may depend on libc fallbacks. A candidate that returns ENOSYS
fails the comparison even if its libc managed to complete the workload.
The optional `checkpoints` record covers all 33 explicit syncs including
setup and final shutdown. `flush_ns` measures only the time in the block
driver's flush calls. The ratio `flush_percent` divides this by the total
time in storage checkpoints. These counters include the driver and device,
and cover a wider interval than the timed `fdatasync_4k` samples.
Archived builds without the timers report a null value.

## Buffer alignment

The optional [offset workload](offsets.c) isolates 64 KiB reads and
overwrites at file offset zero. It tests all eight buffer addresses modulo
eight. The buffer starts 32 to 39 bytes after a page boundary so each
operation touches exactly 17 user pages. The file is allocated and synced
before the first trial. Each direction and address gets five timed batches
of 64 operations. The program verifies all bytes and both 32-byte guards
outside the timed region. Both images must report two checkpoints, one
after allocation and one on shutdown.

```sh
python3 -B tests/bench/compare.py --offsets \
  --before target/bench/protected-original \
  --after target/image/glenda-alpine/release/universal \
  --output target/bench/offsets-repeat --repetitions 3 aarch64 riscv64
```

For a single image, add `--offsets` to the `guest.py` invocation below.
The report reader selects the suite from its workload names and rejects
mixed runs. The 16 ratios have equal weight within this separate suite.
Use the per-offset results to evaluate the corresponding copy paths.
These operations use a hot file range and exclude synchronization.

## Fragmented file reads

Use `--fragmented` on `guest.py`, `compare.py` and `replay.py` to run or
review the [extent workload](fragmented.c). The guest alternates writes to two
files in 4 KiB units, writes a contiguous control and syncs before timing.
Each file gets five batches of 128 reads of the entire 64 KiB range. The
order alternates between batches. Content, EOF and guard checks are outside
the timed sections. The gap file is removed before shutdown.

After a clean shutdown and e2fsck, the runner checks both files with
`debugfs dump_extents -l`. It requires one inline extent for the control
and 16 nonconsecutive physical blocks in one external leaf for the other
file. Replay checks the saved layout against the stopped layer digest and
recomputes the samples from the serial log. The disposable layer is released
after inspection.

```sh
python3 -B tests/bench/compare.py --fragmented --before "$A" --after "$B" \
  --output "$OUT" --repetitions 6 aarch64 riscv64 x86_64
python3 -B tests/bench/replay.py --fragmented "$OUT" --before "$A" --after "$B"
```

## Replay and publish results

Use a trusted `main-public.json` from the live Alpine audit. The
candidate must match the accepted shared disk and every initial root volume.
Pin the hash of the public JSON separately from the hash of acceptance.json.
The replay checks the interleaved run order, every workload binary and raw
measurement, idle samples and candidate checkpoint counters. It omits host
paths and commands. The optional output file must be new and outside the
comparison directory.

```sh
python3 -B tests/bench/report.py target/bench/comparison "$batch/main-public.json" \
  --sha256 "$public_sha256" --output target/bench/guest-results.json
```

The published report ties the measurements to the supplied audit. The host
and the original measurements must still be trusted. The raw comparison
directory is needed for a second replay.

## Other measurements

For a single current image, run the same 13 workloads without the baseline.

```sh
python3 tests/bench/guest.py --output target/bench/one-run aarch64 riscv64
```

For LoongArch64 alone, use a shared image that includes its UEFI loader and
kernel slice, the Alpine loongarch64 fixture and matching probe sysroot.

```sh
python3 -B tests/bench/guest.py --image "$AFTER" --output target/bench/one-la loongarch64
```

For a four-ISA comparison, pass `aarch64 riscv64 x86_64 loongarch64` to
`compare.py`. Both images must boot all four ISAs. The isolated `replay.py`
and audited `report.py` accept ARM64 and RV64 with optional AMD64 and
LoongArch64. Publication requires an exact match to the audited ISA set
and 21 Alpine boots per ISA (84 for all four). The 13 timed workloads
use their own musl PIE and do not establish application or toolchain coverage.
[Single-image rounds](rounds.md) have a separate four-ISA mode.

Review two existing single-boot output trees produced by guest.py and run
the offline tests with these commands.

```sh
PYTHONPATH=tests/bench python3 -B - <<'PY'
from compare import analyze
for arch, report in analyze("target/bench/before", "target/bench/one-run").items():
    print(arch, report["geomean_speedup"])
PY
python3 -B -m unittest discover -s tests/bench
```

## Native user IPC

Build an independent Release ESP for two unprivileged programs. This target
does not boot Alpine. The regular kernel and loaders are built without the
sampling feature. Choose one available host CPU and a fresh output directory.

```sh
cargo xtask --offline ipc-bench
python3 -B tests/bench/test_native.py
python3 -B tests/bench/native.py run target/bench/native --cpu 31 --boots 7
python3 -B tests/bench/native.py replay target/bench/native --sha256 "$REPORT_SHA256"
```

The default release presets and measurements cover AMD64, ARM64 and RV64.
Add `--loongarch64` to both the build and run commands for a four-ISA disk.
For one LoongArch64 boot on that disk, install its EDK2 firmware pair and run

```sh
cargo xtask --offline ipc-bench --loongarch64
python3 -B tests/bench/native.py run target/bench/native-la \
  --cpu "$CPU" --boots 1 --loongarch64 --only loongarch64
python3 -B tests/bench/native.py replay target/bench/native-la --sha256 "$REPORT_SHA256"
```

Set `CPU` to an available logical CPU. Omit `--only loongarch64` to rotate
through all four targets. A single-ISA report lists one measured platform
and retains all disk slice identities. Replay reads this selection from
the report inputs and rechecks all UEFI loaders and kernel slices. Both
disk variants use the same output path, so retain the first image directory
separately when building a second image.

Use the digest printed by the run as `REPORT_SHA256`. For paired trials,
pass `--image "$BEFORE"` and `--compare "$AFTER"` with separate directories
containing `glenda.img` and `slices.json`. The runner validates the kernel
slices and requires identical loaders. It rotates ISA order each round and
alternates which disk boots first. QEMU uses one vCPU and fresh UEFI variables.
The report includes hashes of the firmware, media and each raw console log.

Each boot first exercises immediate and interrupted Call and Short. Then the
sender runs four blocks in Short, Call, Call, Short order. Each block has
145 requests. The 144 intervals span consecutive sender entries to the
scheduler. Each includes the handoff, the receiver's user code adding 10 and
20, reply, next accept, resumption and the sender's return-value checks.
The first 16 intervals of each block warm the path. The remaining 128 per
block yield 256 samples per method per boot. The kernel reads its existing
permit counter and prints samples only after both programs exit. All 584
deliveries must succeed and the queue, cancellation and permission checks
remain active.

Replay recomputes nearest-rank percentiles from counter ticks and verifies
the report byte for byte. Each summary is the median of the corresponding
per-boot statistics. Paired change is the median of individual p50 percentage
changes. Negative values mean lower latency. These are guest-observed
round-trip times on the recorded emulator, including trap and scheduling
costs. They do not establish throughput on physical hardware.
