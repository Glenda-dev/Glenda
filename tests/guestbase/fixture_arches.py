"""Match host fixture tests to the architecture selection passed by xtask."""
import os


def selected():
    arches = os.environ.get("GLENDA_TEST_ARCHES", "aarch64 riscv64").split()
    if (not arches or len(arches) != len(set(arches))
            or set(arches) - {"aarch64", "riscv64", "x86_64", "loongarch64"}):
        raise ValueError("empty, repeated or unknown Alpine test architecture")
    return arches
