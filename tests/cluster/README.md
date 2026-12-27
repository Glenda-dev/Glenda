# Three-guest acceptance

Run from a clean checkout on a Linux host with the [host dependencies](../../README.md#host-setup),
Python cryptography, Go, QEMU system emulators and UEFI firmware for all four ISAs.
Prime the toolchain and module cache before running offline image assembly. Use a private
temporary directory with enough space for the three independent node images and disks.
Each trial uses a single ISA for A, B and C. Images normally contain all four slices.
The guest Go runtime is built by [gonative](../../tools/gonative/build.py) in an isolated overlay.

Add `--cpus 4` to a `tests/cluster/run.py` command to present four virtual CPUs
to each Glenda node. The default is one. Each fresh and recovered node must
report that topology before joining. `membership.json` records `cpus_per_vm`.
The managed Go runtime still uses one scheduler. For simultaneous Native
execution and per-CPU accounting use [Native SMP](../native/smp.md).
The paired web fault comparison still requires one CPU per node.

## Multi-M Go membership

To run the three TLS control participants with multiple Go scheduler threads,
build a separate root and select `--go-smp`. Use the current offline `glenda`
launcher and set `glenda` to its path. The default trial includes a cold boot
and recovery from the same three member disks.

```sh
work=$(mktemp -d)
for isa in x86_64 aarch64 riscv64 loongarch64; do
    python3 -B tools/gonative/build.py --smp "$isa" ./tests/cluster/guest "$work/root/$isa/init"
done
python3 -B tests/cluster/run.py x86_64 --root "$work/root" --glenda "$glenda" \
    --report "$work/report" --workload membership --cpus 2 --go-smp --timeout 350
```

The signed `go-cluster-smp-v1` runtime requires `cluster-v1`, node identity and
configuration. It uses the existing platform boot, TCP and block interfaces,
plus the same per-thread windows, wait and exit operations as standalone Go.
Only membership over mutually authenticated TLS is exercised here. The runner
rejects a managed workload or RXE with this flag. Each guest must report the
expected Go CPU and scheduler counts and a pair of overlapping Native execution
intervals on distinct CPUs and threads. `membership.json` stores the original
counter ranges and frequency under `go_smp` for each phase and node. This
demonstrates parallel user execution in the participant. Device and provider
calls continue to share the serial service gate.

For a combined four-ISA trial, use the above root in a clean checkout with
the launcher built as `./glenda`. Record the revision before launching.

```sh
export GLENDA_REVISION="$(git rev-parse HEAD)"
for isa in x86_64 aarch64 riscv64 loongarch64; do
    python3 -B tests/cluster/run.py "$isa" --root "$work/root" --glenda "$PWD/glenda" \
        --report "$work/reports-$isa" --workload membership --cpus 4 --go-smp --timeout 350 || exit 1
done
python3 -B tests/cluster/go_report.py --checkout . --root "$work/root" "$work"/reports-* > "$work/combined.json"
python3 -B tests/cluster/check_go_report.py "$work"/reports-*
```

The combined report replays each console and build, rejects reused media or
logs, checks membership convergence and requires an increase in version
after recovery. The checkout and executable comparisons are optional. A null
manifest revision stays null even if the supplied checkout matches the launcher.
The second command changes copies of the records and checks for rejection.

## Control and recovery

The default run uses mutually authenticated TLS over TCP. It needs no RDMA device.
The second command also runs a separate profile with isolated cleartext RC data and
authenticated control sessions. Use synthetic test data and obtain explicit approval
for that profile. Follow the [RNIC instructions](rnic/README.md) to build and check the Linux
RXE guests first. Set `rxe` to the directory containing `linux/arch/x86/boot/bzImage` and `initrd`.
The host orchestrates machines and records evidence. Guests execute the protocol and make decisions.

```sh
work=$(mktemp -d)
bash tests/cluster/control.sh cuts "$work/tls"
bash tests/cluster/control.sh cuts "$work/dual" --allow-isolated-rc "$rxe"
python3 -B tests/cluster/control_report.py --matrix cuts --budget --flow \
  "$work/dual"/{tls,rc}-* > "$work/replay.json"
cmp "$work/dual/summary.json" "$work/replay.json"
```

Use a new output directory per command. TLS-only produces four independently checked rows.
The matrix verifier requires eight distinct cells and checks for consistent inputs.
The script runs trials sequentially and stops on failure. Keep raw console logs and build directories
private. Share only reviewed summaries. Guest images contain ephemeral per-node keys.

| Workload | Observation required |
| --- | --- |
| `cuts` | Three journals and simultaneous reboot, handoff boundaries, interrupted quota transfers, physical reservation, flow control, stale tokens and an admitted read |
| `partition` | Majority freshness before and after isolation |
| `review` | Admission during drain, changed inventory and a missing final confirmation |
| `handles` | Cold read after A exits, renamed and unlinked files, offsets, locks and on-disk checks |
| `pairs` | Two wait owners, opposite key orders, lost receipts and repeated requeue requests |

## One application trial

Reuse the four native init programs and launcher produced above. For application workloads
the isolated PCI fabric is needed even on profile 0. By default only A and B map the application window.
With `--profile 1 --allow-isolated-rc`, movement supports `--transfer 1` (inline),
`2` (WRITE) and `3` (READ). Keep every run in a separate directory.

```sh
python3 -B tests/cluster/run.py aarch64 --workload move-claim --cold-only \
  --glenda "$work/dual/glenda" --root "$work/dual/root" --rxe "$rxe" \
  --timeout 350 --report "$work/claim"
python3 -B tests/cluster/move_report.py "$work/claim"
```

## Private backing transfers

Add `--private-memory` to a cold `move`, `move-claim` or `move-queued` trial to assign
only a NIC to each guest. The stopped source exports writable pages in ordered GMG1
fragments. The target stages its own RAM, checks the complete stream and waits for a run
decision. There is no application BAR or shared memory driver in these images. A or B
losing its association while a fragment is outstanding stops the copy.

```sh
python3 -B tests/cluster/run.py riscv64 --workload move-queued --cold-only \
  --private-memory --glenda "$work/dual/glenda" --root "$work/dual/root" \
  --rxe "$rxe" --timeout 350 --report "$work/private-tls-riscv64-queued"
python3 -B tests/cluster/move_report.py --private-memory "$work/private-tls-riscv64-queued"
```

For a complete matrix run each workload on the four ISAs with TLS copy (default),
then in the approved isolated lab use `--profile 1 --allow-isolated-rc --transfer 2`
and `--profile 1 --allow-isolated-rc --transfer 3`. Pass all 36 distinct directories
to `move_report.py --private-memory --matrix`. The verifier checks per-lane completion
counts, both regions and their digests, retained Port state, retirement and the single exit.

The separate admission matrix uses `--workload move-claim --private-memory --private-holds`
with both RC modes and all four ISAs. A attempts to enumerate transfer ranges while a
20 KiB output registration is live, while a stopped companion maps the same writable
page and while a populated anonymous page has only read permission. Release each hold
before proceeding. B must reject exports, gaps and cursor reuse. Use
`move_report.py --private-memory --private-holds --matrix` on these eight runs.
The RNIC is real Soft-RoCE in an isolated VM. The observation is a live registration
before the device posts the transfer. This exercise cannot establish hardware DMA drain.

## Reproducing a complete movement run

The controller builds all four guest init programs once, checks the source revision,
and writes a replayed summary on success. Each line below starts an independent run.
Use an empty output path outside the source tree. The fabric supplies the emulated
windows even for TLS-only trials. The three dual-path commands require approval for
cleartext RC inside the isolated lab.

```sh
bash tests/cluster/control.sh shared "$work/shared-tls" --fabric "$rxe"
bash tests/cluster/control.sh private "$work/private" --allow-isolated-rc "$rxe"
bash tests/cluster/control.sh admission "$work/admission" --allow-isolated-rc "$rxe"
bash tests/cluster/control.sh scale "$work/scale" --allow-isolated-rc "$rxe"
python3 -B tests/cluster/scale_report.py --matrix "$work/scale"/*-move-claim-* > "$work/scale-replay.json"
cmp "$work/scale/summary.json" "$work/scale-replay.json"
```

For the full 36 shared trials, also select the isolated profile on the first command.
The scale run uses 32 cases. Each compares one and 100,000 filesystem aliases with
three fixed method ceilings on both the shared and private memory paths, using TLS
and RC WRITE. The actual Open uses the last alias in the signed process table.
Ordinary movement checks the immutable relation on both ends. Each endpoint still
checks the authorized Portal binding. The alias count does not represent a count of
different open file descriptions. Console receive times use the host monotonic clock.
The first dispatch and the next program effect are separate observations. Both include
serial buffering and host scheduling. The initial BIND calls, thread and map CONTROL
requests, and GMG1 payload bytes are reported separately. The byte totals exclude the
membership and Port protocols, BULK framing, replies, encryption and lower layers.

The [service benchmark](../bench/movement.py) uses paired commits with a common fixture.
It runs mutual TLS over in-process Go connections, with a local platform adapter and one
optional pending Word. Only the second thread in the reuse case can reuse the prior
joins. Output from the benchmark must be kept separate from the three-guest observations.

```sh
python3 -B tests/bench/movement.py "$work/movement" --base c0609d8 --head fecab5c \
  --common-fix fecab5c > "$work/perf.json"
python3 -B tests/bench/movement.py "$work/movement" | cmp - "$work/perf.json"
```

## Web and Linux

For the web matrix see [Native Nginx](../../docs/implementation/native-nginx.md)
and [Linux Persona](../../docs/implementation/linux-persona.md). Use
`matrix.py verify` for the 32 Native Nginx measurements and `web_report.py --matrix`
for the 16 A-off trials. A subset is diagnostic only. The evidence describes emulated guests
and virtual networking. Hardware DMA isolation, physical cache coherence and production latency
require separate measurements.
