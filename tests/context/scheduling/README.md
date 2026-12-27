# GSC1 per-CPU execution and migration

Run from a source checkout with the offline Rust dependencies, Python 3.11+,
EDK II and the four QEMU system emulators used by `tests/context/ipi`. Set
`GLENDA_GENFW` to the host GenFw executable or prepare it with
`sh tools/prepare-genfw.sh`. The LoongArch firmware may also live under
`target/host/firmware/loongarch64`.

```sh
python3 -B tests/context/scheduling/run.py --report /tmp/gsc1-new
python3 -B tests/context/scheduling/run.py --replay /tmp/gsc1-new
python3 -B tests/context/scheduling/negative.py /tmp/gsc1-new
```

For a single architecture pass the same `--arch` to all three commands.
The first command accepts `--glenda PATH` for an existing build tool and
requires a fresh report directory. It reuses the IPI harness to install a
probe in a disposable copy, boot a read-only release development slice with
two CPUs, and check the original rootless boot markers. Each report keeps
serial logs and a JSON summary. Replay validates both the ordered records
and the SHA-256 of each log. The negative tests deliberately bypass digest
checking and reject 21 altered traces per architecture. Older reports
without the bootstrap fields replay the original 16 checks only.

## What the probe exercises

* In the production bootstrap, the initial subject binds two authorized
  RAM pages, references its live first budget, exercises 0410–0415, and
  retires and scrubs both pages before returning its grant. Query 0417
  observes one online CPU before startup and two after acknowledgment.
* In the probe the initial subject uses its actual register gateway and
  installed CSpace to enumerate kind-6 grants through 0401, check hardware
  identities, derive SCHED with REV and pin each branch. It rejects 0416
  without CTL and reads the acknowledged epoch of each CPU through 0417.
  A trusted adapter installs narrower local views of
  these live grants for each CPU. A different target or a handle without
  SCHED cannot query the local scheduler. The adapter also supplies the
  bootstrap role and references to its diagnostic frames and threads.
* Four distinct pages from CorePool back the two GSC1 windows. The policy
  accesses supervisor-only RW decisions and RO events, both NX. The core
  has separate writable aliases. Each 0412 acceptance is followed by
  overwriting its decision slot before dispatch. Submitting the other
  CPU's stale epoch must leave the decision head unchanged. Each 0413 ack follows a
  check of the event, elapsed charge and notification.
* Both CPUs first run user loops with independent timer deadlines. Each
  loop increments a counter, stores it and loads the peer counter into a
  register. The saved registers must show mutual progress inside overlapping
  execution intervals. Two private local frames then alternate with one
  mobile frame. During each of four turns a peer sends a real scheduler IPI
  only after observing another user store. There are 14 user entries, ten
  timer interrupts and four user IPIs.
* The mobile frame crosses 0 → 1 → 0 → 1. Each source retires the old
  translation root and charges execution before export. A wake arrives
  during transfer. Each destination checks the accumulated wake count,
  returns a receipt, and resumes the same PC, integer, TLS and FP state.
  Each source checks ticket completion and rejects late returns. A duplicate
  finish and a finish naming the wrong CPU must fail without a second debit.
* The first subject revokes each branch through its invocation gateway.
  Revocation first leaves both the local view and its original grant pinned.
  Once both policies are quiescent the CPUs break their PTEs, invalidate
  all four aliases on each CPU and check both drain receipts before the
  original leases are returned. The private CorePool storage remains
  reserved until shutdown.

This is a two-CPU supervisor diagnostic with an isolated policy and three
user frames. It covers the kernel state machine and real machine entry in
QEMU. Production policy invocation, general user mapping admission, hardware
hotplug, physical machine timing and scalability require separate evidence.
