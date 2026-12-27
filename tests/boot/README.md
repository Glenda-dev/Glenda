# Boot and media verification

Run `tests/boot/verify.sh` for ARM64 and RV64. Add `--amd64` for a
three-slice UEFI disk. This runs QEMU, checks both build profiles and
tests a reversed preset order. Provision the matching Alpine Mini fixtures,
firmware and offline build tools first. All diagnostic presets boot four CPUs.
The topology checks also boot one and eight CPUs without a data disk. Q35
uses a sparse APIC ID layout in one run and checks that the two low startup
pages are retired before running user code.
Set `GLENDA_OVMF_CODE` and `GLENDA_OVMF_VARS` for custom OVMF paths.
The default accelerator is TCG. Set `GLENDA_X86_ACCEL=kvm` on a KVM host.

Run `bash tests/boot/media_repro.sh` to build committed HEAD offline in
two clean directories with different lengths, one containing spaces. This
compares the complete Alpine GPT disk, all UEFI loaders, signed index,
FatELF files, bindings, and original ELF and check files byte for byte. It
uses a fresh shared test key that is destroyed on exit. Expect new signatures
on separate invocations. Keep the host toolchain, LLGo, GenFw and Cargo
cache fixed. The test needs about 2 GiB of scratch space. The existing
[PE timestamp test](loader_repro.py) independently varies SOURCE_DATE_EPOCH.

Before path remapping, the RV64 GenFw CodeView record and debug information
in all three kernels embedded the build root. On the same host, a repeat of
`2280a1c` with the path fixes and a fixed development key produced 113
identical files. The disk SHA-256 was
`1fe7a1bc77bd086f918fc0df6fbfadd62ad090546c6345e8b8e45dce4a0ac965`.

The debug run stops at four hardware breakpoints in sequence. GDB checks
the kernel entry, the first trusted BootGet and the raw register returns of
unprivileged Query and Short Accept. Each architecture must resume to PASS
after detaching. See [the fixed vectors](../../docs/implementation/call.md)
and `target/reports/glenda-<arch>-uefi/debug/<arch>/gdb.log`.

The second RV64 debug boot uses one hart and a fifth breakpoint to emulate
truncation of the ASID field. It must switch between two distinct roots
using ASID zero. The first debug boot still uses four harts.

The last line of the verification script prints the SHA-256 of
`target/reports/boot-matrix.json`. Keep that digest separately. To replay
the recorded evidence without starting another emulator or overwriting
the report, run

```sh
python3 -B tests/boot/reports.py --target target --sha256 "$BOOT_MATRIX_SHA256"
```

With all three ISAs selected this checks 23 boots. Six use an attached
Alpine disk, seven test CPU topology, six reject altered boot media and
four use GDB. Replay reads the shared and single-ISA ESPs, checks the
debug ELF and entry point, compares register observations in order,
and hashes the raw serial and debugger transcripts. Live checks such as
closing the GDB listener still require the original run.

For the resident Alpine matrix, run the following after preparing all
three signed fixtures. Offline mode applies to build inputs. The live
network gate still contacts the Alpine repository.

```sh
cargo xtask --offline media riscv64-alpine aarch64-alpine x86_64-alpine --test --disk target/alpine --live
```

Run `python3 -B tests/boot/abort.py --arena` separately to test insufficient
contiguous memory on each architecture. The test presents a sparse 4 GiB
block device to a 2 GiB guest. It checks that the driver reports the actual
capacity, the partition releases the small grant before any mount, and the
kernel reports the memory shortage. The original device and checksum cases
remain part of the 30 supplemental boots.

The host fixture tests receive the selected architecture names through
`GLENDA_TEST_ARCHES`. The boot, binding and abort checks compare
`slices.json` to the kernel and EFI loaders read back from the ESP. They
require both original architectures and reject a missing requested slice.

Run `python3 -B tests/boot/test_media.py` for synthetic media checks.
Run `python3 -B tests/boot/media.py` to inspect the prepared debug UEFI
disk and matching base kernels without starting QEMU.

## ACPI power-off

The loader grants S5 only on two recognized QEMU firmware profiles. It
checks the FADT, MADT, MCFG and DSDT identities and checksums, the PCI bus
layout, and the control register's space, width, offset, access size and
address. The S5 type comes from the Q35 or LoongArch virt board policy.
This path does not evaluate AML. On other profiles the kernel parks the CPU.
The grant occupies the boot-private hardware inventory and leaves GBI1
unchanged. LoongArch requires a retained RW device mapping in the active
host root.

With the offline toolchain and firmware installed, build the shared disk
and record the console and QMP shutdown events in separate directories.

```sh
glenda --offline media x86_64-uefi-release loongarch64-uefi-release riscv64-uefi-release aarch64-uefi-release
image=target/image/glenda-uefi/release/universal/glenda.img
work=$(mktemp -d)
for arch in x86_64 loongarch64
do
    python3 -B tests/boot/power.py --arch "$arch" --image "$image" --report "$work/$arch"
    python3 -B tests/boot/power.py --arch "$arch" --image "$image" --report "$work/$arch-unknown" --unknown
done
```

Both cases must print `GLENDA:PASS`. The normal case requires a QMP
`guest-shutdown` event. The second case overrides the OEM table ID,
requires an empty power grant and checks that QEMU stays alive until the
test sends a host `quit` command.
