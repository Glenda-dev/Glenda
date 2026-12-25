"""Check native page-table evidence and isolate the optional RV64 fault injection."""

import unittest

from debug import breakpoints, native_roots, native_transcript


class NativeRoots(unittest.TestCase):
    def test_refuse_missing_or_interleaved_breakpoints(self):
        entry = "0xffffffff80000000"
        _, markers = breakpoints("riscv64", entry, True)
        samples = markers + ["NATIVE_ROOTS=0x8000000000000001,0x8000000000000002"]
        self.assertEqual(len(native_transcript("riscv64", samples, entry, True)), 2)
        for lines in ([], samples[:-1], samples[::-1], samples + samples,
                      samples[:1] + ["NATIVE_QUERY=1,0,2,1"] + samples[1:]):
            with self.subTest(lines=lines), self.assertRaises(RuntimeError):
                native_transcript("riscv64", lines, entry, True)
        with self.assertRaises(RuntimeError):
            native_transcript("riscv64", samples, entry)

    def test_hardware_and_fallback(self):
        examples = {
            "x86_64": "0x7c6e6000,0x7c6ed000",
            "aarch64": "0x2000042d7e000,0x3000042d85000",
            "riscv64": "0x80002000000fcb64,0x80003000000fcb6a",
        }
        for arch, values in examples.items():
            line = "NATIVE_ROOTS=" + values
            with self.subTest(arch=arch):
                native_roots(arch, [line])
                for bad in ([], [line, line], [line + ",0"], [line.replace(",", ", ")]):
                    with self.assertRaises(RuntimeError):
                        native_roots(arch, bad)
        zero = ["NATIVE_ROOTS=0x80000000000fcb64,0x80000000000fcb6a"]
        native_roots("riscv64", zero)
        native_roots("riscv64", zero, no_asid=True)
        with self.assertRaises(RuntimeError):
            native_roots("riscv64", ["NATIVE_ROOTS=" + examples["riscv64"]], no_asid=True)

    def test_wrong_or_shared_hardware_root(self):
        for arch, bad in [
            ("x86_64", "0x8000,0x8000"),
            ("x86_64", "0x1001,0x2000"),
            ("aarch64", "0x2000000001000,0x3000000001000"),
            ("aarch64", "0x2000000000000,0x3000000001000"),
            ("aarch64", "0x3000000001000,0x2000000002000"),
            ("riscv64", "0x8000200000000001,0x8000300000000001"),
            ("riscv64", "0x8000200000000001,0x8000000000000002"),
            ("riscv64", "0x9000200000000001,0x9000300000000002"),
        ]:
            with self.subTest(arch=arch, bad=bad), self.assertRaises(RuntimeError):
                native_roots(arch, ["NATIVE_ROOTS=" + bad])

    def test_only_explicit_rv64_fallback_touches_a_register(self):
        for arch in ("x86_64", "aarch64", "riscv64"):
            commands, _ = breakpoints(arch, "0xffffffff80000000")
            self.assertFalse(any(c.startswith("set $a0 =") for c in commands))
            if arch != "riscv64":
                with self.assertRaises(ValueError):
                    breakpoints(arch, "0xffffffff80000000", True)
        commands, markers = breakpoints("riscv64", "0xffffffff80000000", True)
        self.assertEqual(sum(c.startswith("set $a0 =") for c in commands), 1)
        self.assertIn("NATIVE_TAG_INPUT=2", markers)


if __name__ == "__main__":
    unittest.main()
