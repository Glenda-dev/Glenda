"""QEMU UEFI and modern virtio devices shared by tests and private bundles."""
import argparse
import os
from pathlib import Path
import shutil

EDK = Path(os.getenv("GLENDA_EDK2", "/usr/share/edk2"))
# The source checkout may carry a local unpacked QEMU. A portable bundle
# defaults to installed tools and never searches outside its own directory.
_HERE = Path(__file__).resolve().parent
_IN_TREE = _HERE.name == "boot" and not (_HERE / "run.py").is_file()
_LOCAL = _HERE.parents[1] / "target/x86-host/usr" if _IN_TREE else _HERE / "x86-host/usr"
X86_HOST = Path(os.getenv("GLENDA_X86_HOST", _LOCAL))
PLATFORMS = {
    "loongarch64": (258, "BOOTLOONGARCH64.EFI", "QEMU_EFI.fd", "QEMU_VARS.fd"),
    "x86_64": (62, "BOOTX64.EFI", "OVMF_CODE.4m.fd", "OVMF_VARS.4m.fd"),
    "aarch64": (183, "BOOTAA64.EFI", "QEMU_EFI.fd", "QEMU_VARS.fd"),
    "riscv64": (243, "BOOTRISCV64.EFI", "RISCV_VIRT_CODE.fd", "RISCV_VIRT_VARS.fd"),
}


def check(condition, message):
    if not condition:
        raise RuntimeError(message)


# User-facing QEMU launch range. Guest VM1 and fixed-work measurement
# profiles have separate limits. The kernel bitmap is wider than this.
MAX_LAUNCH_CPUS = 64


def check_cpus(value):
    check(type(value) is int and 1 <= value <= MAX_LAUNCH_CPUS,
          f"invalid CPU count, expected 1 through {MAX_LAUNCH_CPUS}")


def parse_cpus(text):
    if text.isascii() and text.isdecimal() and len(text) <= len(str(MAX_LAUNCH_CPUS)) and not text.startswith("0"):
        count = int(text)
        if count <= MAX_LAUNCH_CPUS:
            return count
    raise argparse.ArgumentTypeError(f"expected 1 through {MAX_LAUNCH_CPUS} virtual CPUs")


def add_cpus(parser, default=4):
    parser.add_argument("--cpus", type=parse_cpus, default=default, metavar="N",
                        help=f"virtual CPUs for this launch (1 through {MAX_LAUNCH_CPUS}, default {default})")


def kernel_args(line="", *, verbose=False, shell=False):
    """Pass one printable command line as a single QEMU fw_cfg value."""
    check(len(line) <= 1023 and all(" " <= c <= "~" for c in line),
          "kernel command line must be printable ASCII (at most 1023 bytes)")
    # Mirror boot/options so both launchers reject bad inputs before QEMU
    # opens a terminal or starts firmware.
    seen_init = False
    for token in line.split():
        key, sep, value = token.partition("=")
        if not sep:
            continue
        if key == "init":
            check(not seen_init and not shell, "conflicting init selection")
            check(value.startswith("/") and len(value) <= 255 and
                  all(part not in ("", ".", "..") for part in value[1:].split("/")),
                  "init requires an absolute executable path")
            seen_init = True
        elif key == "root":
            check(value == "/dev/vda", "only root=/dev/vda is supported")
        elif key == "console":
            check(value in ("ttyS0", "ttyS0,115200", "ttyS0,115200n8"),
                  "only the ttyS0 console is supported")
        elif key == "loglevel":
            check(value in ("quiet", "info", "debug"), "unsupported kernel log level")
        elif key == "glenda.log":
            check(value == "audit", "unsupported kernel log level")
    for option in ("-v" if verbose else "", "init=/bin/sh" if shell else ""):
        if option:
            line += (" " if line else "") + option
    check(len(line) <= 1023, "kernel command line too long")
    return ["-fw_cfg", "name=opt/glenda/cmdline,string=" + line.replace(",", ",,")] if line else []


def terminal_serial(args):
    """Let the guest handle Ctrl-C when a terminal is attached to the UART."""
    index = args.index("-serial")
    check(args[index + 1] == "stdio", "expected a stdio serial console")
    # -serial only accepts the short driver name or a named backend.
    # signal=off belongs to the explicit stdio character backend.
    return [*args[:index], "-chardev", "stdio,id=glenda-console,signal=off",
            "-serial", "chardev:glenda-console", *args[index + 2:]]


def qemu_command(arch):
    binary = "qemu-system-" + arch
    local = X86_HOST / "bin" / binary
    if arch == "x86_64" and local.is_file() and (os.getenv("GLENDA_X86_HOST") or not shutil.which(binary)):
        return [str(local), "-L", str(X86_HOST / "share/qemu")]
    return [binary]


def firmware_paths(arch):
    _, _, code, variables = PLATFORMS[arch]
    if arch == "x86_64":
        default = X86_HOST / "share/edk2" if len(qemu_command(arch)) > 1 else EDK
        fw = Path(os.getenv("GLENDA_EDK2", default)) / "x64"
        return (Path(os.getenv("GLENDA_OVMF_CODE", fw / code)),
                Path(os.getenv("GLENDA_OVMF_VARS", fw / variables)))
    fw = EDK / arch
    if arch == "loongarch64" and "GLENDA_EDK2" not in os.environ:
        choices = [fw, Path("/usr/share/qemu-efi-loongarch64")]
        if _IN_TREE:
            choices.append(_HERE.parents[1] / "target/host/firmware" / arch)
        else:
            choices.insert(0, _HERE / "firmware" / arch)
        fw = next((d for d in choices if (d / code).is_file() and (d / variables).is_file()), fw)
    return fw / code, fw / variables


def drive_name(path):
    """QEMU uses doubled commas within a -drive file argument."""
    return os.fspath(path).replace(",", ",,")


def firmware(arch, disk, tmp, cpus, *, vhe=False):
    check_cpus(cpus)
    check(not vhe or arch == "aarch64", "VHE requires an AArch64 machine")
    code, variables = firmware_paths(arch)
    vars_copy = tmp / f"{arch}-vars.fd"
    shutil.copyfile(variables, vars_copy)
    args = qemu_command(arch)
    if arch == "x86_64":
        accel = os.getenv("GLENDA_X86_ACCEL", "tcg")
        check(accel in ("tcg", "kvm"), "invalid AMD64 accelerator")
        args += ["-accel", accel]
        model, cpu = "q35", "host" if accel == "kvm" else "max"
    elif arch == "loongarch64":
        model, cpu = "virt,acpi=on", "la464"
    elif vhe:
        model = "virt,acpi=off,gic-version=3,secure=off,virtualization=on"
        cpu = "neoverse-n1"
    else:
        model = "virt,acpi=off" + (",gic-version=3" if arch == "aarch64" else "")
        cpu = "rv64" if arch == "riscv64" else "cortex-a72"
    return args + ["-machine", model, "-cpu", cpu, "-nodefaults", "-display", "none",
                   "-monitor", "none", "-serial", "stdio", "-smp", str(cpus), "-m", "2048",
                   "-no-reboot", "-drive", f"if=pflash,format=raw,readonly=on,file={drive_name(code)}",
                   "-drive", f"if=pflash,format=raw,file={drive_name(vars_copy)}",
                   "-drive", f"if=none,format=raw,readonly=on,id=esp,file={drive_name(disk)}",
                   "-device", "virtio-blk-pci,drive=esp,disable-legacy=on,bootindex=1"]


def devices(arch, disk, netdev="user,id=net0", snapshot=False):
    """Resident device slots follow tools/xtask/src/qemu.rs."""
    pci = arch in ("x86_64", "loongarch64")
    args = [] if pci else ["-global", "virtio-mmio.force-legacy=false"]
    args += ["-object", "rng-random,id=entropy,filename=/dev/urandom", "-device",
             "virtio-rng-pci,rng=entropy,addr=0x6,disable-legacy=on" if pci else
             "virtio-rng-device,rng=entropy,bus=virtio-mmio-bus.2"]
    if netdev:
        device = ("virtio-net-pci,addr=0x5,disable-legacy=on,romfile=" if pci else
                  "virtio-net-device,bus=virtio-mmio-bus.1")
        args += ["-netdev", netdev, "-device", device + ",netdev=net0,mac=52:54:00:12:34:56"]
    if disk:
        overlay = "snapshot=on," if snapshot else ""
        device = ("virtio-blk-pci,addr=0x4,drive=root,disable-legacy=on" if pci else
                  "virtio-blk-device,bus=virtio-mmio-bus.0,drive=root")
        args += ["-drive", f"if=none,format=raw,id=root,{overlay}file={drive_name(disk)}",
                 "-device", device + ",serial=glenda-root"]
    return args
