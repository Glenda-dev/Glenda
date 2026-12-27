# Glenda

Glenda boots a Linux user space on its Rust kernel using one UEFI GPT
image for RV64, ARM64, AMD64 and LoongArch64. Each architecture has a native
EFI loader. The kernel and 24 modules are FatELF files. The Linux persona
runs programs directly from an architecture-specific ext4 root. The supplied
roots use Alpine with musl and OpenRC, or Debian with glibc and SysV init.
See the [boot guide](docs/implementation/linux-boot.md) for the root disk
format, kernel arguments, normal login and diagnostic shell.

The [Native environment](docs/implementation/native-nginx.md) boots a shared
four-ISA FatELF root with a [custom Buildroot target](tools/buildroot/README.md),
static and dynamic musl, pthreads and Nginx. The [three-node trials](docs/implementation/cluster.md)
cover migration, service handoff and recovery over authenticated TCP and isolated
Soft-RoCE. See [VM1](docs/implementation/vm1.md) for the AArch64 VHE Linux guest
and [XNU on KHI](runtime/xnu/README.md) for the adapted Mach kernel and two
internal tasks. Each report states the emulated hardware and remaining limits.

The [implementation matrix](docs/implementation/status.md) links the
system and diagnostic results. The four Linux presets use four virtual
CPUs, mutually trusted resident services and at least 2 GiB RAM.
See the [designs](docs/design/README.md), [UEFI handoff](boot/README.md),
[in-tree module contract](docs/implementation/boot-modules.md) and
[Alpine evidence guide](docs/implementation/alpine.md).

The [manual image workflow](tools/ci/README.md) builds and verifies the
complete four-ISA boot disk. It can also publish the same files to GitHub
Releases. The Run workflow button becomes available after the workflow
reaches the default branch.

The [four-ISA acceptance](docs/implementation/four-isa.md) covers 84 primary
and 40 supplemental boots. A [mixed-root run](docs/implementation/mixed-roots.json)
boots the same EFI disk with Debian on AMD64 and Alpine on ARM64.
The [three-ISA acceptance](docs/implementation/three-isa.md) covers
[63 main boots](docs/implementation/acceptance/b778132d0d73/main-public.json) and
[30 supplemental boots](docs/implementation/acceptance/b778132d0d73/supplement-public.json)
from one GPT image. [Independent repeat runs](docs/implementation/three-isa.md#后续独立回归)
keep the reports and image digests separate for each GitHub revision.
The earlier dual-ISA run includes [42 main boots](docs/implementation/alpine-results.json),
[20 supplemental boots](docs/implementation/alpine-supplement.json) and a
[breakdown of syscall returns](docs/implementation/alpine-syscalls.md).
The [guest benchmarks](docs/implementation/guest-bench.md) measure the
accepted image under QEMU TCG. Separate tests exercise [native Short and Call](docs/implementation/call.md)
and the [multi-CPU startup protocol](docs/implementation/alpine-smp.md).

The [guest build procedure](tools/selfhost/README.md) provisions signed
Alpine packages and clones the published GitHub revision inside Glenda.
[Linux 6.12 built by three guests](docs/implementation/linux-three.json)
reached `kernel_init` in independent QEMU boots without a Linux user space.

## Interact over SSH

With the [host tools and Alpine fixtures](#host-setup) installed, build one
preset and open an interactive SSH terminal on the selected root.

```sh
cargo xtask --config aarch64-linux run --disk target/alpine --ssh
```

For offline use, prepare the [signed apk mirror](tools/selfhost/README.md)
under `target/selfhost-apk` and add `--offline`. The temporary root is
discarded on exit. The guest's exit status is passed back to the terminal.
For [persistent builder volumes](tools/selfhost/README.md#独立启动大工作卷),
use `tools/selfhost/run.py` with the matching private disk.

Set `GLENDA_ALPINE_MIRROR=tuna`, `ustc` or `nju` to use a
[Chinese Alpine mirror](docs/implementation/alpine-mirrors.md) for package
preparation and guest application tests. The default is `official`.

With the universal image and root fixtures prepared as below, start a private
Alpine instance and log in from a local terminal. The guest installs the
original server package with apk. QEMU listens on loopback only.

```sh
python3 -B tools/selfhost/ssh.py aarch64 --server openssh --shell
python3 -B tools/selfhost/ssh.py riscv64 --command 'uname -m && apk --version'
```

Choose `aarch64`, `riscv64` or `x86_64`. The command mode passes through the
three standard streams and the SSH exit status. Add `--mirror target/selfhost-apk`
for offline Dropbear with a [prepared mirror](tools/selfhost/README.md). [SSH checks](tests/ssh/README.md)
cover privilege separation, public-key login, binary transfers, an interactive
PTY and cleanup. [Git over OpenSSH](tests/apps/git_ssh.md) also checks push, fetch,
clone and repository integrity across a guest restart.
[Application checks](tests/apps/README.md), [PostgreSQL transactions](tests/apps/postgres.md) and the
[GitHub-based guest rebuild](tools/selfhost/README.md) have separate procedures.
The latter builds the kernel, UEFI loaders and modules, exports the media
after shutdown and checks a new firmware boot on each selected architecture.
The optional Linux build uses a separate work volume.

For a [private 4, 6 or 8 GiB builder volume](tools/selfhost/README.md#独立启动大工作卷),
use the large-volume launcher when the VM is stopped. It defaults to a
disposable snapshot. Add `--persist` to write directly to the volume.

```sh
python3 -B tools/selfhost/run.py aarch64 --disk "$DISK" --ssh
python3 -B tools/selfhost/run.py x86_64 --disk "$AMD64_DISK" --ssh-command 'uname -m && df -h /'
```

For a running build, use the temporary login printed by
`tools/selfhost/rebuild.py --show-ssh`. Keep the working disk attached
to just that VM. Git checkout, dependency checks and compilation use SSH.
The serial channel handles bootstrap, recovery diagnostics and shutdown.

## Run the verified local bundle

This workspace includes a private [test archive](target/bundles/glenda-alpine-3.25.1-09fbbfdd748b.tar.zst),
its [checksum](target/bundles/glenda-alpine-3.25.1-09fbbfdd748b.tar.zst.sha256) and
the [extracted files](target/bundles/glenda-alpine-3.25.1-09fbbfdd748b/README.md).
These generated files live under the ignored `target/` directory. A new
checkout can use the build commands below. The local launcher needs Linux,
Python 3.11+, QEMU system emulation, OpenSBI and the EDK II files listed
under [host setup](#host-setup).

```sh
cd target/bundles/glenda-alpine-3.25.1-09fbbfdd748b
sha256sum -c SHA256SUMS
python3 run.py aarch64 --ssh
python3 run.py riscv64 --ssh-command 'uname -m'
python3 run.py x86_64 --ssh-command 'apk --version'
bash prepare-loongarch64-uefi.sh
python3 run.py loongarch64 --ssh-command 'uname -m'
```

The SSH modes require an OpenSSH client, ssh-keygen, debugfs and e2fsck.
The guest uses apk to install the bundled Dropbear packages offline. The
launcher forwards one random loopback port, pins the server key and removes
the session keys on exit. Omit both SSH options for the serial console.
Run one command at a time. Each uses the verified universal disk and a
temporary copy of the corresponding initial root volume. Serial boot starts
OpenRC through the guest's `/sbin/init`. Log in as `root` with the one-time
password in the local file named by the launcher. Run `poweroff` to shut
down. Use `--shell` for a diagnostic shell and `exit 0` to end that session.
SSH sessions exit with `exit`. Changes to disposable roots disappear on exit.
The guest uses QEMU user-mode networking with outbound access. The volumes contain test account password hashes.
Keep the bundle private. It excludes plaintext credentials, development
signing keys, captures and raw acceptance logs. For an unpacked AMD64
QEMU installation, point `GLENDA_X86_HOST` at its `usr` directory. To produce
a private SSH archive from a complete local batch and prepared
[apk mirror](tools/selfhost/README.md), run
`python3 -B tools/alpine/bundle.py "$BATCH" --ssh-mirror target/selfhost-apk`
before rebuilding the media. Omit the mirror for a serial-only archive.

## Build a universal image and choose a root

Run from the repository root. Named presets leave a local `config.toml`
untouched. The first build needs network access for dependencies. Each
fixture builder authenticates the distribution and creates per-ISA roots.

```sh
cargo xtask media riscv64-linux aarch64-linux x86_64-linux loongarch64-linux
python3 -B tools/alpine/fixtures.py riscv64 aarch64 x86_64 loongarch64
cargo xtask --config riscv64-linux run --disk target/alpine
cargo xtask --config aarch64-linux run --disk target/alpine/aarch64 -v
cargo xtask --config x86_64-linux run --disk target/alpine/x86_64/system.ext4 --shell
cargo xtask --config loongarch64-linux run --disk target/alpine
```

The four Linux presets use four virtual CPUs. Select `--cpus N` with any
integer from 1 through 64 on `run` or `debug` to override a single launch.
The VM1 guest limit is independent of the CPU count of the host kernel.
For example, `cargo xtask --config x86_64-linux run --disk target/alpine --cpus 16`
starts sixteen CPUs. The same option works with `run --ssh`, the selfhost
launchers and the portable bundle's `run.py`. For single-CPU debugging,
use either `--cpus 1` or `--uniprocessor`.

`media` writes [glenda.img](target/image/glenda-alpine/release/universal/glenda.img).
By default `run` builds all four ISA slices and attaches a private copy of
the selected disk. Pass `--dev-slice` for a single-ISA development build. The [LoongArch64 firmware helper](tools/prepare-loongarch64-uefi.sh)
installs a verified EDK II pair under `target/host/firmware` if the host has
none. The serial console starts the guest's init by default. Use `ip a`,
`cat /proc/cmdline`, `readlink /proc/1/exe` and `dmesg` to inspect a boot.

On an AMD64 host, prepare a signed Debian 13 root and use the same launcher.
See [Debian preparation](tools/debian/README.md) for ARM64, RV64 and the
LoongArch64 forky root. The [four-platform report](docs/implementation/debian-four.json)
covers glibc 2.41 and 2.44, SysV init, login, services and package persistence.

```sh
python3 -B tools/debian/prepare.py x86_64 --configure --output target/debian/services
cargo xtask --config x86_64-linux run --disk target/debian/services
cargo xtask --config x86_64-linux run --disk target/debian/services --ssh
cargo xtask --config x86_64-linux test --disk target/debian/services --live
```

To run [the same checks](tests/debian/README.md) on four prepared service
volumes, use their common parent. The directory can also contain an
architecture-specific link to an Alpine fixture.

```sh
cargo xtask media riscv64-linux aarch64-linux x86_64-linux loongarch64-linux \
  --test --disk target/debian/portable --live
```

A directory can select different distributions in the same invocation.
After preparing the above Debian root and ARM64 Alpine fixture, run the
[mixed live check](docs/implementation/linux-boot.md#混合根卷验收).

```sh
roots=$(mktemp -d)
ln -s "$PWD/target/debian/services/x86_64" "$roots/x86_64"
ln -s "$PWD/target/alpine/aarch64" "$roots/aarch64"
cargo xtask media x86_64-linux aarch64-linux --test --disk "$roots" --live
```

For a raw root, use `--disk /path/to/system.ext4`. Check the
[ext4 geometry and memory limits](docs/implementation/linux-boot.md)
before preparing it. Arbitrary private images keep their own login settings.

## Full guest acceptance

```sh
tests/alpine/verify.sh --amd64 --loongarch64
# With all host dependencies and signed fixtures already cached
tests/alpine/verify.sh --offline --amd64 --loongarch64
```

Both invocations include a live external connection from the guest to
Alpine's official HTTPS repository. They run A1–A3, B1–B2, N1–N2, power
loss and failed package deployments. The runner checks the image, kernel,
drivers, signed service routes, disk continuity, syscall traces, packet
captures and return codes, then reopens all 84 main boot records for audit.
The four-ISA suite adds 40 supplemental boots. Omit `--loongarch64` for
63 main boots. Omit both architecture flags for the original RV64 and
ARM64 pair (42 main boots).
It prints the private run directory and a separate shareable JSON summary.
Additional boots check FP state, address translation, vector I/O, rejected
service policies, bad root volumes and a power cut after a successful sync.
The run retains both signed repository indexes and the OpenSSL package
downloaded by each guest. The independent auditor verifies the downloads
again with authenticated host apk-tools and the signed Mini keyring.
The full script prints the batch directory under `target/reports/alpine/`.
It contains private `main/` and `supplement/` evidence and their shareable
`main-public.json` and `supplement-public.json` summaries. The latter pins
the former by SHA-256. The script fails if the source changes during the run.

```sh
cargo xtask media riscv64-linux aarch64-linux x86_64-linux --test --disk target/alpine --live
```

This shorter entry runs the main matrix. Omitting `--live` skips N2 and the
report remains incomplete. `--offline` controls host dependency resolution
independently of guest network access. For repeated offline Cargo launches
also set `CARGO_NET_OFFLINE=true` for the launcher itself.

## Host setup

The test host runs x86-64 Arch Linux, Rust 1.103 nightly, LLVM/Clang and
LLD 23, Go 1.27.5 and QEMU 11.2. Install the Rust targets on the toolchain
that runs Cargo and rustc.

```sh
rustup target add riscv64imac-unknown-none-elf aarch64-unknown-none-softfloat aarch64-unknown-uefi \
    x86_64-unknown-none x86_64-unknown-uefi
```

- Install Cargo, Bash, GNU Make, GCC, a C++20 compiler, CMake, Ninja, Clang,
  LLD, LLVM tools, Go, Python 3.11+, curl, GNU tar, coreutils, util-linux
  (including sfdisk, unshare and flock) and mtools with SOURCE_DATE_EPOCH
  support (tested with 4.0.50).
- Install system and user QEMU for all three targets, OpenSBI, EDK II and GDB
  with support for the target architectures. `GLENDA_EDK2` overrides `/usr/share/edk2`.
- Root preparation uses GnuPG, e2fsprogs with tar import, bsdtar, fakeroot,
  OpenSSL and pacman-key with the Arch keyring to verify the host apk tool.
  Network tests require libpcap, iproute2, QEMU user networking, unprivileged
  user/network namespaces and access to the public Alpine CDN for N2.
  The independent Z3 checks use uv to install a pinned solver under target.

| QEMU target | EDK II code | Variable template |
| --- | --- | --- |
| riscv64 | `riscv64/RISCV_VIRT_CODE.fd` | `riscv64/RISCV_VIRT_VARS.fd` |
| aarch64 | `aarch64/QEMU_EFI.fd` | `aarch64/QEMU_VARS.fd` |
| x86_64 | `x64/OVMF_CODE.4m.fd` | `x64/OVMF_VARS.4m.fd` |

For AMD64, `GLENDA_OVMF_CODE` and `GLENDA_OVMF_VARS` select matching firmware
files. Q35 boots via UEFI with modern-only PCI virtio devices. The boot tests
exercise 1, 2, 4 and 8 vCPUs. Once the startup handshake completes, each
online CPU can run user threads, preempt and enter services. See the
[CPU migration tests](tests/smp/symmetric.md) and the
[Native thread tests](tests/native/smp.md). TCG is the default.
On an AMD64 Linux host with accessible `/dev/kvm`,
use `GLENDA_X86_ACCEL=kvm cargo xtask --config x86_64-linux run --disk target/alpine`.
KVM requests host CPU features. The published timing samples use TCG.

RV64 builds prepare GenFw from a digest-checked EDK II source archive.
Go modules use one LLGo NewGen revision for all four targets. Online builds
resolve the upstream dev head once. Offline builds reuse the latest verified
product snapshot. Set `GLENDA_LLGO_REV` to a full lowercase commit hash to
select a specific revision in either mode. For example, to prepare the
reviewed snapshot for offline use, run
`GLENDA_LLGO_REV=36993b18d86e4b77221249972831fdeec2773038 tools/llgo/resolve.sh --online`.
The separate Go runtime diagnostics use that reviewed snapshot and leave
the product selection unchanged. To prepare only the diagnostic compiler,
run `tools/llgo/resolve.sh --online --diagnostic` before going offline.

Generated artifacts, dependency caches, test credentials and private
captures stay in `target/`. Keep the signing seed in `target/host/keys/`
private. Removing it requires rebuilding all kernels and signing new
catalogs. The firmware and kernel image are trusted inputs for these tests.

## Diagnostics and other checks

```sh
cargo xtask --config riscv64-uefi check
cargo xtask --config aarch64-uefi plan
cargo xtask media riscv64-uefi aarch64-uefi --test --disk target/alpine
tests/boot/verify.sh --amd64
cargo xtask --offline go-diagnostic
```

The `*-uefi` diagnostics exercise user IPC and return after `GLENDA:PASS`.
All three architectures exercise [Call delivery and one-shot replies](docs/implementation/call.md)
on the boot CPU and each secondary. The AMD64 topology check also uses
nonconsecutive APIC IDs.
The independent [Go diagnostics](docs/implementation/go-runtime.md) check
actual LLGo suspension, precise roots and module unloading. The optional data path compares a driver
read of the first 4096 bytes against the Mini baseline. The offline script
also verifies one and eight CPUs, two profiles, identical base kernels,
damaged media, dynamic module unloading and GDB at the high kernel entry.
The [offline replay procedure](tests/boot/README.md) produces the local
report `target/reports/boot-matrix.json`.

The media builder gives mtools a UTC timestamp from `SOURCE_DATE_EPOCH`,
defaulting to 2000-01-01. The boot regression reverses the input preset
order and checks that the rebuilt GPT disk has the same SHA-256. The check
assumes the same binaries and local development key. Different toolchains,
build paths and keys can still change the artifacts.

| Command | Effect |
| --- | --- |
| `cargo xtask defconfig` | Install the RV64 diagnostic default in config.toml. Use --force to replace a different file. |
| `cargo xtask --config aarch64-uefi-base run` | Run a single-ISA kernel without modules. |
| `cargo xtask --config riscv64-uefi image` | Build a disk without launching it. |
| `cargo xtask --config aarch64-uefi debug` | Pause at reset and print loopback GDB commands. |
| `cargo xtask --config riscv64-uefi pack` | Package both module architectures in target/dist/. |
| `cargo run -p glenda-idl -- generate --out target/bindings` | Generate Rust, C++ and Go bindings. |

```sh
cargo test --locked --workspace
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
go test -race -mod=readonly ./services/... ./tests/...
go test -race -tags glendaguest ./tests/guestfiles
tests/verification/run.sh
verify/kernel/core/run.sh
tests/bench/core.sh
python3 tests/bench/guest.py --output target/bench/one-run aarch64 riscv64 x86_64
```

See the [verification scope](verify/kernel/core/README.md),
[guest benchmarks](tests/bench/README.md), [native compilation and mapping costs](docs/implementation/vm-bench.md),
[ext4 benchmarks](docs/implementation/ext4-bench.md),
[host Go measurements](docs/implementation/host-bench.md)
and [nightly Rust benchmarks](docs/implementation/core-bench.md).
