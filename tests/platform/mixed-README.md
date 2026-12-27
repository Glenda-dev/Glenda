# Mixed VirtIO on UEFI virt with a device tree

The two JSON reports cover QEMU 11.2.0 TCG with one CPU, 2048 MiB of RAM,
EDK II and ACPI disabled. The AArch64 run used Cortex-A72 with GICv3 and the
RV64 run used rv64 with the PLIC. Each architecture used its own development
ESP built from the loader and interrupt changes under test. The ESP stayed
read-only on a separate modern PCI block controller throughout the runs.

## Check the recorded evidence

From the checkout root, Python 3.11 or newer can check the reports offline.

```sh
python3 -B tests/platform/mixed.py --arch aarch64 --replay tests/platform/mixed-aarch64.json
python3 -B tests/platform/mixed.py --arch riscv64 --replay tests/platform/mixed-riscv64.json
python3 -B tests/platform/test_mixed.py
```

Replay requires all eleven cases and checks device identity, address and
interrupt records, SSH and persistent readback flags, and the three explicit
loader rejections. Add `--image PATH` to compare the ESP bytes with the stored
SHA-256. Without the ESP only the digest format can be checked. Replay checks
internal consistency. The JSON files are unsigned and replay cannot establish
the origin of the logs or repeat the guest I/O.

To check the exact recorded report bytes against this revision, run

```sh
sha256sum -c <<'HASHES'
7698173a21eabf340c4e7e6cb2af715f3ab52237fbf446076135504c032ce2d0  tests/platform/mixed-aarch64.json
dd7657238aa88e97f172ae4611df41523e1e789aa23d9e9a78f14ffbbe13fd51  tests/platform/mixed-riscv64.json
HASHES
```

## Run new trials

Use a Glenda Alpine bundle with `glenda.img`, the matching `ARCH.ext4` and
the offline Dropbear mirror in `ssh/`. Install the two QEMU system emulators,
EDK II, the SSH client and debugfs. The firmware helper reads
`GLENDA_EDK2` or defaults to `/usr/share/edk2`. Set `BUNDLE` to an absolute
bundle directory. The report destination must be new.

```sh
out=$(mktemp -d)
for arch in aarch64 riscv64
do
    python3 -B tests/platform/mixed.py --arch "$arch" --bundle "$BUNDLE" \
        --report "$out/$arch.json" || exit 1
    python3 -B tests/platform/mixed.py --arch "$arch" --replay "$out/$arch.json" \
        --image "$BUNDLE/glenda.img" || exit 1
done
```

The recorded trials used development images and separate input paths. With
cached build dependencies and the matching offline mirror, reproduce that
layout for either architecture by setting `arch` and running

```sh
out=$(mktemp -d)
glenda --offline --config "$arch-alpine" image --release --dev-slice --image-dir "$out/esp"
python3 -B tests/platform/mixed.py --arch "$arch" --image "$out/esp/glenda.img" \
    --root "target/alpine/$arch/base.ext4" --ssh "$BUNDLE/ssh" --report "$out/report.json"
```

Use `--dry-run` to inspect QEMU arguments or `--case 5` to isolate one trial.
Omit `--report` in either mode. A fresh firmware variable store and writable
copy of the Alpine root are used per trial. A live positive trial boots
Alpine, checks the architecture and writable ext4 root over SSH, writes and
syncs a random token, then reads it back with debugfs after shutdown.

## Interpret the cases

In cases 0 through 7, bits 0, 1 and 2 place the data disk, network and
entropy device respectively on PCI. A clear bit selects MMIO. The fixture
uses PCI slots 11, 9 and 13 and MMIO buses 29, 10 and 19 on ARM or 7, 3 and
5 on RV64. These positions belong to the test harness. The loader obtains
the host ECAM and memory windows from the device tree and the endpoint
locations and BARs from EFI PCI I/O. It excludes the loaded image's controller.
A successful PCI root must match the data disk BDF even with the ESP present.

The MMIO RNG requires a vector, claim, acknowledgement and completion event.
The PCI RNG uses polling with IRQ zero. Resident startup requires a successful
VirtIO entropy queue completion before starting services. The trials cover
emulated coherent devices and do not establish physical hardware behavior,
PCI interrupt delivery or IOMMU support.

Each duplicate case adds one PCI endpoint beside its MMIO counterpart.
The loader must emit the explicit cross-bus ambiguity message before kernel
entry. A timeout or unrelated EFI error fails the trial.
