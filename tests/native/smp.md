# Native Rootfs pthread SMP

Run from the checkout with a built four-slice Native SDK. The static run needs
the four stripped-capable static entry images and each sysroot's libc.a.
The dynamic run uses the SDK's pthread staging files and signed interpreter.

```sh
python3 -B tests/native/smp.py --arch x86_64 --sdk "$SDK" --glenda "$GLENDA" --report /tmp/native-x86
python3 -B tests/native/smp.py --arch x86_64 --sdk "$SDK" --dynamic --glenda "$GLENDA" --report /tmp/native-dynamic
python3 -B tests/native/smp.py --replay /tmp/native-x86
```

The same commands accept aarch64, riscv64 and loongarch64. Use --image FILE
in place of --sdk to exercise an already signed image containing this workload.
Each measurement boots the same read-only ESP with 2 GiB and 1, 2, 4 or 8
CPUs. QEMU uses its normal TCG configuration. Leave GLENDA_X86_ACCEL unset.
The workload is a single Native process. Four pthreads rendezvous through
user memory, maintain separate TLS and errno, run four rounds of eight million
32-bit arithmetic steps, call getpid and write, and return independently checked
results through pthread_join. The initial thread checks all four joins and exits.
Serial logs include preparation, individual exit and whole-process exit.

The controller counts syscall traps separately from B2 requests. It measures
time just around tasks::run_on using the CPU clock sampled in the guest.
The reported pair is the largest observed intersection with another CPU's most
recent completed interval for a different TID. It includes trap entry and return.
It is evidence of overlapping guest execution intervals. It cannot establish
host CPU residency, speedup, hardware latency or isolation. The single-CPU
reference uses the serial scheduler. At least two CPUs must process syscalls
and timer preemptions in each multicore run, with observed idle and user IPIs
and at least one millisecond of overlapping guest intervals. With five
threads, some CPUs can legitimately have no user traps in the eight-CPU run.

Replay checks raw serial hashes, the C source hash, state transitions, distinct
IPC and stack addresses, per-CPU counts and both measured intervals. It tests
rejection of missing overlap, missing timer preemption and failed arithmetic.
The recorded ESP digest is for separate comparison with the retained image.
Only portable summaries are checked in. Replaying requires the original logs.

The included static measurements used 4dce3ce with the four-ISA IPI series
and Native scheduler in an isolated checkout. Intermediate machine-specific
initialization changes were confined to their own architecture. They predate
the dynamic-interpreter extension. No shared service stack is entered
concurrently. A single Native service gate serializes B2 processing on the
CPU owning the syscall. Managed Go handover and ARM EL2 use their original
serial paths.

## Join ownership and stack lifetime

```sh
python3 -B tests/native/smp.py --arch x86_64 --sdk "$SDK" --owner --glenda "$GLENDA" --report /tmp/native-owner
python3 -B tests/native/smp.py --replay /tmp/native-owner
```

The static owner probe uses the Native GNA1 and GUB1 layouts and B2 adapter
directly so a thread can leave with its join still outstanding. Each boot
runs four owner-first, four target-first and eight racing exits. A surviving
caller must be able to join an abandoned target. Repeating a completed join
with its original operation ID must leave a replacement sentinel untouched.
The test requires EBUSY for removing a prepared stack and for removing or
revoking a running stack. Modifying the TLS initializer between preparation
and start must prevent execution. Abandonment and completed joins must
permit the corresponding mappings to be removed.

Replay checks the 36 preparations, 32 actual child exits and final result.
The short probe requires overlapping intervals and syscalls on multiple
CPUs in SMP runs. It has no minimum duration, timer or IPI count threshold.
Use the arithmetic probe above to check those properties.

## Recorded builds

The dynamic reports exercise the asynchronous Native scheduler and musl
interpreter before the join lifetime changes. The owner reports include
those changes. All use the same isolated base and IPI series as above.
The Nginx summary records four-CPU dynamic HTTP boots before the lifetime
changes and two AMD64 worker-replacement boots after them. Use the matching
Native Nginx images for each mode.

```sh
python3 -B tests/native/http_check.py "$HTTP_IMAGE" --arch x86_64 --cpus 4 --jobs 1 --stage "$HTTP_STAGE" --report /tmp/native-http
python3 -B tests/native/http_check.py "$LIFECYCLE_IMAGE" --arch x86_64 --cpus 4 --jobs 1 --mode lifecycle --report /tmp/native-life
```

Task CPU numbers describe the traced file requests. A sequence of requests
on one keep-alive connection does not measure concurrent HTTP throughput.

## Publication observed by a sibling thread

```sh
python3 -B tests/native/smp.py --arch x86_64 --sdk "$SDK" --window --glenda "$GLENDA" --report /tmp/native-window
python3 -B tests/native/smp.py --replay /tmp/native-window
```

The static probe assumes the current 4 KiB Native window layout and verifies
the GUB1, GQR1 pointers and 16-entry ring before observing any submissions.
One pthread remains the sole producer and consumer. Its 128 getpid requests
wrap the ring eight times. The initial thread acquires cq_tail and checks
sq_head, both cookies, completionSeq, epoch, status and business. It waits
for cq_ack before permitting the owner to reuse a slot. The observer never
submits, acknowledges or changes the window. The owner reports its return
through a relaxed atomic, so the observer takes publication ordering from
the actual queue. A single CPU exercises preemptive progress through the
handshake. On multiple CPUs the runner checks overlapping guest intervals
on two CPUs. No fixed affinity or minimum timer rate is assumed.

## Batched admission and backpressure

```sh
python3 -B tests/native/smp.py --arch x86_64 --sdk "$SDK" --batch --glenda "$GLENDA" --report /tmp/native-batch
python3 -B tests/native/smp.py --replay /tmp/native-batch
```

The probe invokes the existing ABI 1 Submit and Ack methods directly. The
ordinary musl adapter still makes one request at a time. Two pthreads each
own a private Pair, one producer and one consumer, and deliberately use
identical cookies in different windows. Each checks a bad handle and the
rejection of a tagged non-B2 request. In eight rounds both threads hold
16 unacknowledged completions at a barrier. The probe checks AGAIN at full
capacity, RANGE for an excessive Ack, idempotent Ack of five, partial
acceptance of five out of eight, BUSY on a repeated cookie and a corrected
suffix. An incorrect epoch must reveal no cursor. The probe compares every
byte of each CQE, including all unacknowledged entries across slot reuse.

The final 16-entry submission per thread starts with two relative sleeps
and ends with 14 process identity queries. After each wake the original
service bank resumes the admitted suffix before issuing another user
permit. The two waits are serialized within each Pair. The test checks
418 completions across both windows. It exercises multiple admitted requests
and delayed service, without assuming parallel Go service execution.
Image changes, thread lifetime operations, process creation and termination
and managed handoff require a quiescent single-record submission. The
Native service gate remains shared across service calls.

## Two endpoint objects on one submission ring

```sh
python3 -B tests/native/smp.py --arch x86_64 --sdk "$SDK" --route --glenda "$GLENDA" --report /tmp/native-route
python3 -B tests/native/smp.py --arch x86_64 --sdk "$SDK" --unbound --glenda "$GLENDA" --report /tmp/native-unbound
python3 -B tests/native/smp.py --replay /tmp/native-route
python3 -B tests/native/smp.py --replay /tmp/native-unbound
```

The static route image opts in with the exact line
`bind unix.process.identity` in its approved `etc/glenda/grants`. This
requires the Unix provider and process authority. The launcher installs
the extra SEND at 0x4a and the protected receiver's RECV at 0x4b for each
authorized Pair. The extra endpoint accepts only Process.identity with
which=0. Entering a handle in an SQE cannot create a grant. The unbound
probe tries that slot without the launch grant and requires BAD_HANDLE
with unchanged cursors in all four thread generations.

Each authorized submission uses 16 slots. The first request blocks on a
relative sleep, the second is another primary request, and records 2 to 4
use the independent endpoint. The test checks exact publication order
2, 3, 4, 0, 1, 5 through 15. Record 2 returns the PID, while 3 and 4 must
deny a different method and a different identity selector. Each result
is compared byte for byte, preserving the submitted cookie while assigning
completionSeq in actual completion order. Reusing the same thread slot
across four epochs checks retirement and rejection of stale submissions.

The two FIFO heads and occupancy counters are independent. A single thread
owns its SQ, cookie namespace, completion budget and CQ. Both endpoints
run through the same authorized service instance. This experiment covers
progress during a parked operation, not parallel Go service invocation.

## Contention and parked waiters

Use each supported ISA with the static SDK. Keep each report directory
with its four serial logs for replay.

```sh
python3 -B tests/native/smp.py --arch x86_64 --sdk "$SDK" --glenda "$GLENDA" --contention --report /tmp/locks
python3 -B tests/native/smp.py --arch x86_64 --sdk "$SDK" --glenda "$GLENDA" --park --report /tmp/park
python3 -B tests/native/smp.py --replay /tmp/locks
python3 -B tests/native/smp.py --replay /tmp/park
```

Each contention run creates four pthreads twice, reusing slots in a new
generation. Each worker takes the mutex 32 times, tries the fast path
and blocks on EBUSY. A guard checks mutual exclusion during 8192 steps
of a deterministic recurrence. Each worker then passes a turn 16 times,
broadcasting and rechecking the predicate under the mutex.

Guest CLOCK_MONOTONIC intervals include measurement and syscall costs.
Throughput divides 256 acquisitions and 128 turns by the respective
summed phase durations across both waves. The split is the last arrival
at the turn phase. Turn wait starts at the predicate loop, clipped at
the split, and includes mutex reacquisition. P95 uses nearest rank.
Jain's index measures shares of the first 64 acquisitions per wave.
Full-wave shares are equal by construction. The longest gap counts peer
acquisitions before a worker's first success or between successes.
These finite observations cannot establish starvation freedom.

The park run waits for four condition waiters and then sleeps for 50 ms.
One waiter times out, one is cancelled under mutex contention and runs
cleanup exactly once, and two leave on broadcast. Both waves must join
all threads. On SMP the kernel must also observe all workers inside
their idle-entry intervals with five pending replies and no runnable
work. The observation brackets the idle calls and cannot establish
simultaneous physical CPU halt.

## Same-image wake policy control

```sh
python3 -B tests/native/fair.py --arch x86_64 --sdk "$SDK" --glenda "$GLENDA" --rounds 2 --report /tmp/fair
python3 -B tests/native/fair.py --replay /tmp/fair
```

The runner builds one contention image or accepts `--image PATH`.
It checks the image digest after booting both policies at 2, 4 and 8 CPUs.
Each subsequent trial rotates the first CPU count and reverses policy
order. The single CPU uses a different scheduler and is excluded.
The user workload, timer quantum, boot image and service entry are shared.

The SMP Native scheduler reads `glenda.native.wake=round|hint` once.
Omission selects round. Duplicate or invalid selections fail initialization.
Round uses the per-CPU rotating ready cursor. Hint adds a bit for each
resumed reply eligible to run. It uses the same cursor among candidates.
A choice that differs from round leaves the cursor intact and forces
the next successful dispatch on that CPU to use round. Hints do not
reserve an execution slot, change the grant or send a preemption IPI.

The log counts hint mask reads (probes), atomic clears on a successful
claim (clears), observed set bits at clear time (claimed), and dispatches
different from round on the same ready snapshot (changed). A ready bit
can cycle between observation and claim. The mask is advisory. These
counts omit publication and retirement writes. Per-CPU idle and user
IPI counts reflect delivered interrupts, which can coalesce. They do
not measure cache transfers or sent IPI messages.

Pass `--check-options` to also test the omitted key and rejection of
invalid and duplicate keys at two CPUs.

## Earlier alarms and serialized service time

```sh
rustc --edition 2024 --test tests/native/deadlines.rs -o /tmp/native-deadlines
/tmp/native-deadlines
python3 -B tests/native/smp.py --arch x86_64 --sdk "$SDK" --glenda "$GLENDA" --alarm --report /tmp/alarms
python3 -B tests/native/smp.py --replay /tmp/alarms
```

Each of eight waves arms two one-second condition waits. After both
waiters release the mutex, the main thread stays runnable for 10 ms.
It inserts a 40 ms timeout, checks at least 40 ms and less than 900 ms
elapsed, cancels one waiter and broadcasts to the other. The test checks
one cleanup, two joins and new logical thread generations in every wave.
The 900 ms bound detects sleeping to the old deadline. It is a test
margin under TCG, not a hardware guarantee.

On SMP, earlier counts successful requests to interrupt an idle owner
when the new earliest deadline precedes the one it published. Moves
counts changes of CPU between successive future alarm waits. These
counters establish that both paths ran. They do not associate every
IPI delivery with a distinct timeout. The user checks cover settlement.
The serial scheduler uses the same pthread probe without SMP counters.

The service gate serializes the invocation identity, alias refresh,
record area and signed service. Per-CPU entries count dispatch, due
scan and transfer visits. Wait ticks bracket acquisition. Hold ticks
cover the work after acquisition up to the final accounting sample.
They include scheduling delay and measuring overhead. Neither includes
the final join and logging phase. Requests count received operations.
Batches count visits with more than one request, including any resumed
suffix. Peak is the largest request count in a visit. Divide tick sums
by the guest clock frequency. Sums of waits can overlap across CPUs.

Finite word waits have a fixed admission deadline, converted with the
boot clock scale and rounded upward. They no longer require a scan
every millisecond. Cancellation, explicit wake and retirement update
the same slot before reuse. An earlier deadline interrupts the current
owner and the owner rechecks publication before waiting. Signal-aware
sleep and device waits still need a bounded scan. Their next check
is scheduled one millisecond from the prior scan, rounded up to ticks.
Contention and unavailable CPU time can delay the actual visit.

## Locating long service visits

Run the static `--park` and `--owner` modes on ARM64. Each SMP CPU
reports aggregate first seals, reader targets and drain ticks. A
separate snapshot describes its longest serialized visit. It records
the trap, due-scan or alarm-transfer path, time before and during
dispatch, validated service code when available, and the drain that
occurred inside the visit. An empty sample is valid on an idle CPU.
The snapshot stays local to the worker. A first seal updates the
shared drain sample under the existing gate. A nested drain of a
sealed domain does not update it. Idle entry and ordinary service
calls need no shared counter writes for this measurement.

## Caller-side queue comparison

```sh
python3 -B tests/native/sender.py --arch x86_64 --probe queue --sdk "$SDK" --glenda "$GLENDA" --report /tmp/sender
python3 -B tests/native/sender.py --replay /tmp/sender
python3 -B tests/native/smp.py --queue --arch x86_64 --sdk "$SDK" --glenda "$GLENDA" --report /tmp/default
```

Repeat with aarch64, riscv64 or loongarch64. The comparison accepts
`--image FILE` for a signed workload of the same kind. Each sweep boots
the same image at 4, 2 and 8 CPUs, local first except at 2 CPUs.
`--probe batch` checks backpressure, an accepted prefix before failure,
repeat ACK, stale epoch, invalid destination and a sleeping receiver.
`route` exercises an independent identity request behind a blocked primary.
`unbound` checks refusal without the explicit identity grant.
`owner` and `contention` cover lifetime and ordinary pthreads.
Keep the logs and report together for replay. Replay compares log digests
and decoded counters, rejects policy and CPU census mutations and checks
that the overlap detector rejects a fabricated same-CPU pair.

The SMP command line defaults to `glenda.native.queue=gate`.
`glenda.native.queue=local` admits the issuing CPU to its own endpoint
while it holds the execution reader lease. Before admission a stale alias
generation, unavailable try-lock or failed identity check sends the whole
operation through the ordinary service path. The sender holds one lock at
a time. Each SQE is copied and authorized with the existing channel budget.
The endpoint publishes cursors and any fresh CQ records before unlock.
A non-copyable receipt carries the result and cursor tuple into serialized
service for queued work and successful fully drained ACKs. Service checks
task, TID and root again before using this receipt. It never resubmits
the accepted prefix. A retired caller's continuation is discarded. Timer
and direct returns rejoin the same rotating ready set. Business dispatch,
signal delivery and mapping changes retain their existing serialization.
Single CPU execution uses the original path.

The queue probe runs four threads in four rounds, primary, mixed, mixed,
primary. Each thread has a private SQ/CQ and endpoint OIDs. Mixed alternates
the normal endpoint and the expressly granted identity-only endpoint on
that SQ. All requests read the same process identity. Each worker submits
24 batches of 16 per round, compares every complete CQ record, peeks and
consumes the notification, checks an empty wait and stale cancellation,
and acknowledges in two halves. Each round times 1536 identities from
the earliest worker start to the latest completion using guest monotonic
nanoseconds. This includes checking and ACKs. A sweep must observe at least
one pair of successful local submissions on distinct CPUs and thread slots
with intersecting guest tick intervals. The spans cover sender work and
publication. They include host descheduling and do not measure concurrent
business execution.

`NATIVE_QUEUE` reports caller attempts, local admissions, elapsed local
ticks, errors (including expected rejections), accepted SQEs, successful
ACKs and local handovers to serialized service. Subtract local from attempts
for pre-admission fallbacks. Subtract handovers from local for direct returns.
All these fields are zero in gate mode. Existing service counters include
setup, waits, worker barrier traffic and teardown, so totals can vary even
at identical application work. Raw results are in the external report.

## Checked ACK and signal delivery

```sh
rustc --edition 2024 --test tests/native/quiet.rs -o /tmp/native-quiet
/tmp/native-quiet
python3 -B tests/native/ack.py --arch x86_64 --sdk "$SDK" --glenda "$GLENDA" --report /tmp/signal-ack
python3 -B tests/native/ack.py --replay /tmp/signal-ack
python3 -B tests/native/ack.py --probe static --sdk "$SDK" --glenda "$GLENDA" --report /tmp/pending
python3 -B tests/native/ack.py --replay /tmp/pending
python3 -B tests/native/ack.py --probe contention --rounds 3 --sdk "$SDK" --glenda "$GLENDA" --report /tmp/ordinary-ack
```

Build the SDK with the Native musl `rt_sigpending` binding. The command
accepts the other three ISA names and an existing `--image FILE`. The static
probe runs once on one CPU with default settings and once on four CPUs
with checked ACKs. Replay requires both SIGUSR1 deliveries to the main
thread, one before worker start and one after worker exit. The short TLS
worker may finish without overlapping the parent. An ACK or contention
sweep boots one static Rootfs at 4, 2 and 8 CPUs. At each core count the launch
order rotates through `checked`, `local` and `gate`. Three sweeps rotate the
starting policy through all three possibilities. The default stays `gate`.

Only `glenda.native.queue=checked` can skip the service visit after a fully
drained ACK. A successful empty signal query on the ordinary delivery path
publishes a slot, logical thread generation and service revision. A query
first clears the target slot. Every other process operation opens an odd
revision and closes it on return. This includes notifications from other
providers, mask changes, signal return, retirement and transfer. Revision
exhaustion disables the shortcut. The issuer checks before admission and
after publishing its ACK. It cannot skip a signal continuation. An invalid
or changed answer sends the committed receipt to service exactly once.
The process service remains the only selector of pending signals.

The caller records per-CPU drained ACKs, direct returns and proofs that
changed after admission. The difference between drained and direct counts
is the number of serialized local ACKs, including changed proofs. These
figures exclude pre-admission fallbacks. The Rust tests exercise the actual
publication code, including a forced two-thread invalidation interval.

Each guest reuses one slot for eight logical TIDs. A worker checks an empty
pending set, observes a blocked directed signal, unmasks it and receives
twelve more signals while running. Each exits with another signal still
blocked. Four jobs are cancelled and run cleanup. A stale TID must return
ESRCH after reuse. The guest checks one handler invocation for each
accepted unblocked pulse. Replay also checks the 104 signal delivery lines
in generation order and rejects changes to slot identity, cancellation,
ACK totals or policy. The companion contention sweep uses ordinary musl
mutexes and condition variables with unchanged work and timing definitions.

## Isolating checked ACKs from Submit

```sh
python3 -B tests/native/ack.py --isolate --probe contention --sdk "$SDK" --glenda "$GLENDA" --report /tmp/ack-cost
python3 -B tests/native/ack.py --isolate --probe ack --sdk "$SDK" --glenda "$GLENDA" --report /tmp/ack-delivery
python3 -B tests/native/ack.py --replay /tmp/ack-cost
python3 -B tests/native/ack.py --replay /tmp/ack-delivery
```

Use `--isolate` to replace local in a sweep with `glenda.native.queue=ack-only`.
All three policies run the same image within each sweep. Under ack-only
only ACK can use local admission. Submit and other operations use gate.
Both checked policies use the same signal revision, post-publication
check and fallback receipt. Gate remains the boot default.

Each CPU reports service entries, total wait, total hold and their maxima
in guest ticks for Submit (0x510), ACK (0x511) and other gate entries.
Classify by the dispatched Invoke method. Other includes idle, faults,
early returns and lifecycle operations. Service time includes setup and
teardown. Per-CPU counts and sums must add to the gate totals, and maxima
must match the largest group value. Direct ACKs skip the gate entirely.
An ACK that needs service after local publication counts as one ACK
visit. Its earlier local admission is outside the hold interval.

Replay checks every ack-only lane. Each attempt either completed locally
without a handover or reached service, including pre-admission fallback.
In the ordinary contention probe each business request has one Submit.
The last process exit has no returning ACK. Summed ACK service entries
plus direct returns therefore equal the request count minus one.
