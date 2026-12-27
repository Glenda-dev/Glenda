"""Compile (never execute) prohibited instructions and check the profile gate."""
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[3]/"tools/xnu"))
import audit


class Activation(unittest.TestCase):
    def assemble(self, output, instruction):
        subprocess.run(["clang", "--target=aarch64-none-elf", "-march=armv8.3-a",
                        "-x", "assembler", "-c", "-", "-o", output],
                       input=f".text\n.globl start\nstart: {instruction}\nret\n",
                       text=True, check=True)

    def test_neon_leaves(self):
        source = Path(__file__).resolve().parents[3] / "runtime/xnu/simd.S"
        with tempfile.TemporaryDirectory() as tmp:
            image = Path(tmp) / "hosted.o"
            def build(code):
                subprocess.run(["clang", "--target=aarch64-none-elf", "-x", "assembler",
                                "-c", "-", "-o", image], input=code, text=True, check=True)
            original = source.read_text()
            build(original)
            audit.check(image, True)
            with self.assertRaises(ValueError):
                audit.check(image)
            for bad in (original.replace("mrs x1, fpsr", "mrs x1, fpcr"),
                        original.replace("#516", "#512"), original.replace("bank ldr", "bank str"),
                        original + "fmov d0, x1\n", original.replace("msr fpcr, x1", "nop")):
                build(bad)
                with self.assertRaises(ValueError):
                    audit.check(image, True)

    def test_rejections(self):
        cases = (
            ("msr tpidrro_el0, x0", "machine instruction"),
            ("msr tpidr_el1, x1", "machine instruction"),
            ("mrs x0, tpidrro_el0", "machine instruction"),
            ("msr daifset, #2", "machine instruction"),
            ("msr vbar_el1, x0", "machine instruction"),
            ("svc #0x80", "machine instruction"),
            ("mov x18, x9", "reserved x18"),
            ("fmov d0, x1", "FP/SIMD"),
            ("add v0.4s, v1.4s, v2.4s", "FP/SIMD"),
            ("paciasp", "pointer authentication"),
            ("autibsp", "pointer authentication"),
            ("xpaci x9", "pointer authentication"),
            ("ldraa x0, [x1]", "pointer authentication"),
            ("blrab x1, x0", "pointer authentication"),
            ("mov sp, x0", "carrier SP"),
            ("add sp, x0, #16", "carrier SP"),
        )
        with tempfile.TemporaryDirectory() as tmp:
            f = Path(tmp)/"hosted.o"
            for insn, reason in cases:
                with self.subTest(instruction=insn):
                    self.assemble(f, insn)
                    with self.assertRaisesRegex(ValueError, f"Unsupported {reason}"):
                        audit.check(f)
            self.assemble(f, "sub sp, sp, #16\nadd sp, sp, #16")
            audit.check(f)
            f = Path(tmp)/"xnu.o"
            self.assemble(f, "mrs x18, cntvct_el0\nhvc #0\nwfi")
            with self.assertRaisesRegex(ValueError, "Unsupported reserved x18"):
                audit.check(f)


if __name__ == "__main__":
    unittest.main()
