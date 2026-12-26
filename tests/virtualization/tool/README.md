# AArch64 Native management workload

Only an approved root with `etc/glenda/chimera.client` set to the line
`tool-v2` and the matching static `guest.elf` requests these clients.
The default CLI builds omit both files. The hardware VM and hosted KHI
profiles use the same application source, tested in isolated QEMU.
Each client executes at EL0. The signed Chimera management module runs
at EL0 or at the kernel's actual execution level.

## Reproduction

Build the KHI images as in [runtime/xnu](../../../runtime/xnu/README.md).
Run from the repository root with a fresh report directory.

```sh
python3 -B tests/virtualization/khi/check.py "$images" \
  --glenda "$glenda" --offline --release --placement both \
  --access-probe --resource-probe --links --move-probe --tool \
  --timeout 260 --report "$report"
python3 -B -m unittest discover -s tests/virtualization/khi
cargo test --offline -p glenda-core
go test ./services/executive/partition/view ./services/virtualization/chimera/manager
```

This uses ordinary TCG and four-slice images. The `--move-probe` workload
requires the Mach port and parallel CPU configuration. The standalone KHI
fixture can use `--tool` without that flag. The verifier checks hashes,
separate principals, execution order, receipts, authorization failures,
actual imported sends and completed retirements.

## Authority and observations

| Client | Initial logical rights | Checks |
| --- | --- | --- |
| launch | Manager.launch, View.reader | Reads the plan, directory and first entry. A stale version, wrong selector and changed retry fail. Uses Manager.prepare, obtains Guest.operator and starts the instance. Rechecks grant, start and closed grant. Exits before guest execution. |
| audit | Manager.audit | Reads the plan and obtains Guest.observer via inspect. Checks Running through status. Guest.start and Manager.control must be denied. No terminal branch is issued. |
| terminal | Access.terminal | Transparent channel access must be denied. Acquires Stream via Access.console, reads the actual KHI acceptance message into its initial heap and closes both references. No manager or View is issued. |

Each process has a new private root, thread, GNA1 block, epoch and
managed proxy. The SDK issues 0510 and 0511 through SVC and exits via
0526. After each retirement the supervisor clears all three RAM grants.
The guest console tap retains the first 4096 bytes for this workload.
The last two processes run after guest execution and before instance
retirement. The read tests retained output, without interactive writes.

The supervisor checks protected sender identity, live module exports
and message bounds. It uses an independent downstream IPC for D87.
The 0602 operation echo is verified before publishing a logical handle
through B2. No client receives a raw SEND. Go checks scopes, manages
device reservations and executes instance transitions. Rust converts
messages, serializes calls, and retains bounded receipts per process.
Indeterminate transport failures isolate the run.

The launch and terminal proxies use same-partition 0403. For audit the
delivery manager supplies a dedicated proxy CSpace in partition 2 with a
restricted 0404 import for each authorized endpoint from partition 1.
The unimported attempt must fail. The two approved SEND branches carry
seven IPC transactions. Each 0510 checks one bounded proof, keeping
source, import and target leases through 0602 and the matching CQ Ack.
Core tests revoke an import after Take, reject repeat delivery, check
expiration, and require pending replies to drain before retirement.

This workload covers the selected methods and an Endpoint SEND import.
It does not implement other imported object types, cross-partition
attachments, process recovery, Port.observe or an interactive terminal.
File, agent and tunnel scopes have separate authorization tests. Those
checks do not exercise the corresponding guest data paths.

## Earlier measurements

The [kernel](kernel.json) and [user](user.json) reports are retained for
the earlier two-client tool-v1 workload at fe04ec9. Two user-placement
attempts stopped before that tool launched with `manager did not yield
via SVC`. The recorded user rerun added trap diagnostics, without
changing the budget. Those earlier runs do not cover tool-v2 or 0404.

## Three-client measurements

The [tool-v2 report](tool-v2.json) records one full ordinary TCG batch.
The xnu-12377.121.6 port completed all four combinations. Each used
16 launch requests, 9 audit requests and 5 terminal requests. The same
tool image and the same four-slice kernel were used throughout. An
earlier launch stopped on the reserved service deadline before the
workload. No deadline was relaxed. A separate dev-slice user-placement
regression with the tool omitted passed both KHI profiles using fixed
instruction counting after an ordinary TCG reservation overrun.
These samples are functional evidence only.
