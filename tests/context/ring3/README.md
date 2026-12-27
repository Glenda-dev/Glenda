# AMD64 user transitions across processors

Run from a Git checkout with Python 3.11 or newer, the Glenda x86_64 kernel
and UEFI build dependencies, Clang, GNU objcopy, QEMU and OVMF. The runner uses
the repository's [Q35 launcher](../../boot/qemu_platform.py). Select an unused
report directory. The default accelerator is TCG. KVM requires an x86 host
with XSAVE, AVX and FSGSBASE exposed to the guest.

```sh
cargo fetch --locked
python3 -B tests/context/ring3/run.py --report target/context/ring3-01
python3 -B tests/context/ring3/run.py --replay target/context/ring3-01
```

The first command populates the Cargo cache. The test builds offline. To use
a CLI already built from the same source revision, append
`--glenda target/cargo/debug/glenda` to the report command. Set `TMPDIR`
to choose the temporary build filesystem. Each run copies build inputs from
the checkout, including uncommitted Rust sources, and installs three hooks
in the temporary copy of `kernel/arch/src/smp.rs`. It assembles the user
fixture there and builds one x86_64 release image using the base preset.
The temporary image, development signing material and Cargo outputs are
discarded on exit. Report files comprise three serial logs, an image digest
and a JSON summary. The digest identifies the tested image. Replay reads
the logs and checks their hashes against the summary.

The one-CPU control runs the ordinary IPC and isolation fixtures without
secondary processors. On two and four CPUs the probe waits for SIPI retirement
and the initial remote Call exchange. Q35 assigns APIC IDs 0, 1, 2 and 4 to
the four-CPU run. Each CPU uses its own kernel stack, TSS and timer. All
participants rendezvous before entering a common user address space. Each
sees a different FS and GS data pair. The code executes WRGSBASE, reads the
original shared page and saves a CPU-specific value in the upper half of
YMM0. A syscall returns to the kernel. The resumed user loop makes no further
calls until the local timer interrupts it. A third entry extracts the upper
lane and rereads GS. Each exit must restore kernel CR3.

After all CPUs publish retirement of their user mappings, the BSP changes a
single leaf of the common user root. The fourth entry on every CPU must read
`0x762c` at the same virtual address where it previously read `0x45b5`.
The BSP publishes the completion mask only after checking every CPU's result.
Ordinary IPC and timer checks must still finish.

Replay runs 25 rejection checks using private copies of the logs. They cover
wrong topology, missing isolation, unexpected workers on the one-CPU control,
corrupt GS, FS, YMM, timer, CR3 and remap records, omitted processors,
duplicate results and missing SIPI retirement. These test the evidence parser.
The probe checks the actual transitions in the guest. It does not measure
scheduler throughput or require simultaneous progress on the physical host.

This fixture uses the high mappings copied by `Tables::private_root`. The
resident Persona root also needs its secondary kernel stacks mapped. Use the
[resident pthread test](../../smp/run.py) to exercise that separate path.
