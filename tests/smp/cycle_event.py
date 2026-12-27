#!/usr/bin/env python3
"""Exercise the actual Rust IPI state machine with a one-bit host interrupt."""
from pathlib import Path
import subprocess as sp
import tempfile

HERE = Path(__file__).resolve().parent
IPI = HERE.parents[1] / "kernel/arch/src/smp/ipi.rs"


def main():
    # Mock the privileged x86 sleep instruction. The state machine, gates,
    # send path, accounting and all orderings stay in the production module.
    text = IPI.read_text()
    hlt = 'unsafe { core::arch::asm!("sti", "hlt", "cli", options(nostack)) };'
    if text.count(hlt) != 1:
        raise RuntimeError("missing x86 idle primitive")
    with tempfile.TemporaryDirectory() as td:
        out = Path(td)
        (out / "ipi.rs").write_text(text.replace(hlt, "machine::wait_irq()?;"))
        (out / "driver.rs").write_text(Path(__file__).with_suffix(".rs").read_text())
        binary = out / "control"
        sp.run(["rustc", "--edition=2024", "-O", out / "driver.rs", "-o", binary], check=True)
        # Each process has a separate, fresh CPU registration.
        for scenario in ("before", "during", "late", "shutdown", "cancel", "failure",
                         "park-closed", "park-pending", "park-stale", "park-early-irq", "park-race"):
            sp.run([binary, scenario], check=True, timeout=10)
            print(scenario, "passed")


if __name__ == "__main__":
    main()
