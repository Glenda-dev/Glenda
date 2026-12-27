"""Check the linked ARM64 activation after LTO, including aliased PAC hints."""
import os
import re
import subprocess
import sys
from pathlib import Path


def disassemble(elf):
    return subprocess.check_output([
        "llvm-objdump", "-d", "--mattr=+pauth,+fp-armv8,+neon", elf
    ], text=True)


def unsupported(elf, line, reason):
    raise ValueError(f"Unsupported {reason} in {elf.name}: {line.strip()}")


# Require each named leaf exactly once. The words constrain the base
# register, every vector offset, the two control fields and the return.
def neon_leaves():
    return {
        "khi_neon_save": [0x3d800000 | i << 10 | i for i in range(32)] +
        [0xd53b4421, 0xb9020001, 0xd53b4401, 0xb9020401, 0xd65f03c0],
        "khi_neon_load": [0x3dc00000 | i << 10 | i for i in range(32)] +
        [0xb9420001, 0xd51b4421, 0xb9420401, 0xd51b4401, 0xd65f03c0],
    }


def check(elf, simd=False):
    allowed = {"hvc", "wfi", "mrs"} if elf.stem == "xnu" else set()
    leaves = neon_leaves() if simd else {}
    expected = iter(())
    seen = set()
    count = 0
    for line in disassemble(elf).lower().splitlines():
        label = re.fullmatch(r"[0-9a-f]+ <([^>]+)>:", line)
        if label:
            if next(expected, None) is not None:
                unsupported(elf, line, "truncated SIMD leaf")
            expected = iter(leaves.pop(label[1], ()))
            continue
        instruction = re.fullmatch(r"\s*[0-9a-f]+:\s+([0-9a-f]{8})\s+(\S+)\s*(.*)", line)
        if not instruction:
            continue
        count += 1
        word, op, operands = instruction.groups()
        required = next(expected, None)
        if required is not None:
            if int(word, 16) != required:
                unsupported(elf, line, "SIMD leaf encoding")
            continue
        operands = operands.split("<")[0].split("//")[0].strip()
        if op in allowed:
            if op == "mrs" and not operands.endswith("cntvct_el0"):
                unsupported(elf, line, "system register")
            seen.add(op)
        elif op.startswith(("pac", "aut", "retaa", "retab", "braa", "brab",
                            "blraa", "blrab", "xpac", "ldraa", "ldrab", "eretaa", "eretab")):
            unsupported(elf, line, "pointer authentication")
        elif op in ("<unknown>", ".word", ".inst", "mrs", "msr", "svc", "smc", "hvc",
                    "wfi", "wfe", "eret", "sys", "sysl", "at", "ic", "dc", "tlbi"):
            unsupported(elf, line, "machine instruction")
        if re.search(r"\b(?:[vqdzshbp][0-9]+|za|zt0|ffr)\b", operands):
            unsupported(elf, line, "FP/SIMD or extended register")
        if re.search(r"\b[wx]18\b", operands):
            unsupported(elf, line, "reserved x18")
        if elf.stem == "hosted" and re.match(r"w?sp,", operands) and not (
                op in ("add", "sub") and operands.startswith("sp, sp, #")):
            unsupported(elf, line, "carrier SP assignment")
    if leaves or next(expected, None) is not None:
        raise ValueError("missing or incomplete SIMD leaf")
    if not count or seen != allowed:
        raise ValueError(f"wrong hardware entry set in {elf.name}: {seen}")


if __name__ == "__main__":
    for path in sys.argv[1:]:
        check(Path(path), os.getenv("KHI_SIMD") == "1")
