import unittest

import binutils as b


class BinutilsTest(unittest.TestCase):
    def test_loongarch(self):
        arch = "loongarch64"
        self.assertEqual((b.size_mib(arch), b.memory(arch)), (512, 3072))
        self.assertEqual(set(b.tool_names(arch, {})), set(b.NAMES) - {"tcc"})
        self.assertEqual(set(b.programs(arch)), set(b.PROGRAMS))
        self.assertEqual(set(b.products(arch)), set(b.PRODUCTS) - {"tiny"})
        with self.assertRaises(RuntimeError):
            b.tool_names(arch, {"future.apk": {"P": "tcc"}})

    def test_missing_tools(self):
        for step, tool in (("PASS-build", "tcc"), ("PASS-profile", "dwp")):
            line = "unavailable-" + tool
            b.check_limits("loongarch64", step, [line])
            for bad in ([], [line, line], ["unavailable-gcc"]):
                with self.assertRaises(RuntimeError):
                    b.check_limits("loongarch64", step, bad)

    def test_legacy(self):
        for arch in ("x86_64", "aarch64", "riscv64"):
            self.assertEqual(b.size_mib(arch), 4096)
            self.assertIn("tiny", b.products(arch))
            self.assertIn("tcc", b.tool_names(arch, {}))
            self.assertEqual("dwp" in b.programs(arch), arch != "riscv64")
            self.assertTrue(b.valid_script(arch, b.DRIVER, b.DRIVER_SCRIPT))
            self.assertFalse(b.valid_script(arch, "another", b.DRIVER_SCRIPT))
        self.assertFalse(b.valid_script("loongarch64", b.DRIVER, b.DRIVER_SCRIPT))


if __name__ == "__main__":
    unittest.main()
