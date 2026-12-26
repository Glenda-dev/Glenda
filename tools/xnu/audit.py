"""Check the linked ARM64 activation after LTO, including aliased PAC hints."""
import re
import subprocess
import sys
from pathlib import Path


def disassemble(elf):
    return subprocess.check_output([
        "llvm-objdump", "-d", "--mattr=+pauth,+fp-armv8,+neon", "--no-show-raw-insn", elf
    ], text=True)


def unsupported(elf, line, reason):
    raise ValueError(f"Unsupported {reason} in {elf.name}: {line.strip()}")


def check(elf):
    allowed = {"hvc", "wfi", "mrs"} if elf.stem == "xnu" else set()
    seen = set()
    count = 0
    for line in disassemble(elf).lower().splitlines():
        instruction = re.fullmatch(r"\s*[0-9a-f]+:\s+(\S+)\s*(.*)", line)
        if not instruction:
            continue
        count += 1
        op, operands = instruction.groups()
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
    if not count or seen != allowed:
        raise ValueError(f"wrong hardware entry set in {elf.name}: {seen}")


if __name__ == "__main__":
    for path in sys.argv[1:]:
        check(Path(path))
