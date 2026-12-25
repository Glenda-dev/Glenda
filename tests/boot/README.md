# Boot and media verification

Run `tests/boot/verify.sh` for ARM64 and RV64. Add `--amd64` for a
three-slice UEFI disk. This runs QEMU, checks both build profiles and
tests a reversed preset order. Provision the matching Alpine Mini fixtures,
firmware and offline build tools first. AMD64 uses Q35 with a single CPU.
Set `GLENDA_OVMF_CODE` and `GLENDA_OVMF_VARS` for custom OVMF paths.
The default accelerator is TCG. Set `GLENDA_X86_ACCEL=kvm` on a KVM host.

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
