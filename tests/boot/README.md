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

The debug run stops at four hardware breakpoints in sequence. GDB checks
the kernel entry, the first trusted BootGet and the raw register returns of
unprivileged Query and Short Accept. Each architecture must resume to PASS
after detaching. See [the fixed vectors](../../docs/implementation/call.md)
and `target/reports/glenda-<arch>-uefi/debug/<arch>/gdb.log`.

For the resident Alpine matrix, run the following after preparing all
three signed fixtures. Offline mode applies to build inputs. The live
network gate still contacts the Alpine repository.

```sh
cargo xtask --offline media riscv64-alpine aarch64-alpine x86_64-alpine --test --alpine --live
```

The host fixture tests receive the selected architecture names through
`GLENDA_TEST_ARCHES`. The boot, binding and abort checks compare
`slices.json` to the kernel and EFI loaders read back from the ESP. They
require both original architectures and reject a missing requested slice.

Run `python3 -B tests/boot/test_media.py` for synthetic media checks.
Run `python3 -B tests/boot/media.py` to inspect the prepared debug UEFI
disk and matching base kernels without starting QEMU.
