"""Shared TCG setup and interrupt evidence for four-CPU storage probes."""

import re

from plic_runtime import check, firmware, kernel_args

LABEL = {"riscv64": "hart", "aarch64": "mpidr", "x86_64": "apic", "loongarch64": "cpuid"}


def command(arch, image, td, dev, *, depth=True, commit=False, trace=False, refill=False, writeback=False):
    cmd = firmware(arch, image.resolve(), td, 4)
    if arch == "x86_64":
        check(cmd[cmd.index("-accel") + 1] == "tcg", "expected Q35 TCG")
    else:
        cmd += ["-accel", "tcg"]
    if arch == "loongarch64":
        cmd[cmd.index("-m") + 1] = "1536"
    options = "init=/ioprobe glenda.log=audit glenda.blk.batch=8"
    if arch in ("riscv64", "aarch64"):
        options += " glenda.blk.irq=1"
    options += " glenda.blk.runtime=async glenda.smp.batch=1"
    if commit and commit != "off":
        options += " glenda.blk.commit=" + ("all" if commit == "all" else "1")
    if writeback:
        options += " glenda.blk.writeback=1"
    if refill:
        check(commit == "all", "refill requires all journal writes")
        options += " glenda.blk.refill=1"
    if trace:
        options += " glenda.blk.trace=1"
    if depth:
        options += " glenda.smp.depth=1"
    # kernel_args appends -v last, which would override audit for tracing.
    return cmd + dev + kernel_args(options, verbose=not trace)


def controller(lines, arch):
    check(arch in LABEL, "unexpected storage architecture")
    irq = [s for s in lines if s.startswith("GLENDA:ROOT_IRQ ")]
    lanes = [s for s in lines if s.startswith(("GLENDA:MSIX_LANE ", "GLENDA:EXTIOI_LANE "))]
    if arch in ("riscv64", "aarch64"):
        check(not lanes and len(irq) == 1 and irq[0].startswith(f"GLENDA:ROOT_IRQ {LABEL[arch]}=")
              and irq[0].endswith(" retired=1"), "wrong MMIO preload")
    else:
        check(not irq and len(lanes) == 4, "wrong PCI interrupt profile")
        allocated = 0
        vectors = set()
        for i, lane in enumerate(lanes):
            prefix = (rf"GLENDA:MSIX_LANE cpu={i} apic={i} bdf=0x20 vector=(226)"
                      if arch == "x86_64" else
                      rf"GLENDA:EXTIOI_LANE cpu={i} cpuid={i} bdf=0x20 vector=(\d+) cascade=[2-5]")
            m = re.fullmatch(prefix + r" private=(\d+)", lane)
            check(m, "wrong interrupt destination")
            vector, size = map(int, m.groups())
            check(32 <= vector <= 255 and size > 0 and not size % 4096, "invalid interrupt lane")
            vectors.add(vector)
            allocated += size
        check(len(vectors) == (1 if arch == "x86_64" else 4)
              and any(s.startswith("GLENDA:IO_RETIRED ") and s.endswith(f" zeroed={allocated}")
                      for s in lines), "incomplete PCI retirement")
    return LABEL[arch]
