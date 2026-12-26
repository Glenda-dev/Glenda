# AArch64 Native management workload

The opt-in signed root contains `etc/glenda/chimera.client` with the line
`tool-v1` and the static `guest.elf` built by this directory. Both clients
run at EL0 on isolated QEMU. The manager can run as a signed user module or
a kernel module. The CLI omits both client files by default.

After building the KHI images as in [runtime/xnu](../../../runtime/xnu/README.md),
run from the repository root with a fresh report directory.

```sh
python3 -B tests/virtualization/khi/check.py "$images" \
  --glenda "$glenda" --offline --release --placement both \
  --access-probe --resource-probe --links --move-probe --tool \
  --timeout 260 --report "$report"
python3 -B -m unittest discover -s tests/virtualization/khi
cargo test --offline -p glenda-core
```

The command uses ordinary TCG and the four-slice images. `--move-probe`
requires the Mach port and the parallel CPU configuration. The log checker
also accepts `--tool` without that flag for the standalone KHI fixture.

* The supervisor prepares the selected instance under its approved View.
  The first process queries the plan, obtains Guest.operator via
  Manager.control, and reads status before and after Guest.start. Its
  repeated grant and start use the original receipts. A repeated grant
  after closure reports Closed. This process exits before guest execution.
* The second process has Manager.audit and a separately issued
  Access.terminal branch. After execution was observed, it reads status
  via Guest.observer. Start, control and a transparent channel are denied.
  Access.console supplies Stream. A read into the initial heap checks
  the guest's actual serial output for the KHI acceptance message.
  The tap retains up to 4096 bytes. This workload checks console reads,
  not interactive writes or a live terminal.
* Each process has a fresh root, thread, GNA1 block, epoch and proxy.
  The SDK issues 0510 and 0511 through SVC and exits via 0526.
  The managed adapter resolves the caller from protected channel state,
  checks the signed manager's live exports and uses a second IPC for D87.
  An operation echo and a logical handle belong to different replies.
  Only the proxy owns each restricted SEND installed by same-partition
  0403. Rust owns message conversion and receipt bookkeeping. Go handles
  scope decisions and instance transitions. The receipt cache is bounded
  per process. A transport failure isolates the run.
* The verifier checks image hashes, distinct principals, receipt,
  rejection and grant counts, execution ordering, and both retirements.
  The scopes workload separately checks file, agent and tunnel authority.
  This does not certify those services' end-to-end Native data paths,
  generic process recovery, or comprehensive guest lifecycle tooling.

## Recorded runs

[Kernel placement](kernel.json) and [user placement](user.json) are separate
ordinary TCG reports for xnu-12377.121.6. Kernel placement completed both
boots in the first full batch. The next two user placement attempts
stopped before the tool launched with `manager did not yield via SVC`.
The recorded user placement rerun added a failure diagnostic with trap,
PC and SP. The budget remained unchanged. The different kernel digests
reflect separate builds. These successful runs provide functional evidence
only. They do not establish a failure rate or a real-time guarantee.
