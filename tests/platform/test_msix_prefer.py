"""Host-only parser and command tests. No guest or successful synthetic report."""
import contextlib
import io
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.dont_write_bytecode = True
import msix_prefer as m


class Prefer(unittest.TestCase):
    def test_hardware(self):
        for arch in m.automatic.PCI:
            self.assertEqual(len(m.cases(arch)), 5 if arch == "x86_64" else 4)
            for case in m.cases(arch):
                with self.subTest(arch=arch, case=case), patch.object(
                        m.blk, "firmware", return_value=["tcg-host", "-m", "1024", "-accel", "tcg"]) as fw:
                    cmd = m.command(arch, case, Path("image"), Path("."), Path("disk"))
                    fw.assert_called_once_with(arch, Path("image").resolve(), Path("."), 4)
                    block, = [s for s in cmd if s.startswith("virtio-blk-pci,")]
                    self.assertIn("addr=0xd," if case == "move" else "addr=0x4,", block)
                    self.assertEqual("vectors=0" in block, case in ("strict", "novectors"))
                    self.assertEqual("intel-iommu" in cmd, case == "remapping")
                    self.assertIn("glenda.blk.runtime="+("async" if case == "strict" else "auto"),
                                  " ".join(cmd))
        self.assertRaises(RuntimeError, m.plan, "loongarch64", "remapping")
        self.assertRaises(RuntimeError, m.cases, "riscv64")

    def test_unavailable(self):
        p = m.plan("x86_64", "novectors")
        lines = ["GLENDA:BLK_MSIX policy=prefer grant=0 reason=no-vectors", "GLENDA:ENTRY",
                 "GLENDA:POWER pm1a=0x604 sleep_pa=0x0 sleep_va=0x0",
                 "GLENDA:RESOURCE instance=1 virtio=2 transport=2 bdf=0x20 irq=0 pa=0x8000004000"]
        self.assertEqual(m.authority(lines, "x86_64", p)["lanes"], [])
        for bad in (lines[1:], lines[::-1], lines+lines[:1], lines+lines[-1:],
                    lines+["GLENDA:MSIX_LANE cpu=0"], lines+["GLENDA:IO_ERROR"],
                    lines+["GLENDA:IO_STORED"], lines+["GLENDA:ROOT_IRQ"]):
            self.assertRaises(RuntimeError, m.authority, bad, "x86_64", p)
        self.assertRaises(RuntimeError, m.authority, lines, "x86_64", m.plan("x86_64", "remapping"))
        for wrong in ("GLENDA:IO_POLICY request=auto mode=async cpus=4 journal=1 writeback=1 refill=1",
                      "GLENDA:IO_POLICY request=auto mode=poll cpus=4 journal=0 writeback=0 refill=0"):
            with self.assertRaisesRegex(RuntimeError, "IO_POLICY|fallback"):
                m.automatic.inspect(lines+[wrong, "GLENDA:ROOT_DEVICE bytes=4096"], "x86_64", "fallback", 4096)

    def test_lane_ownership(self):
        p = m.plan("loongarch64", "move")
        lines = ["GLENDA:BLK_MSIX policy=prefer grant=1 reason=available", "GLENDA:ENTRY",
                 "GLENDA:POWER pm1a=0x0 sleep_pa=0x100e001c sleep_va=0x1000",
                 "GLENDA:RESOURCE instance=1 virtio=2 transport=2 bdf=0x68 irq=0 pa=0x4000c000"]
        lines += [f"GLENDA:EXTIOI_LANE cpu={i} cpuid={i} bdf=0x68 vector={64+i} cascade=3 private=4096"
                  for i in range(4)]
        lines += ["GLENDA:PARTITION epoch=7 roles=0x1", "GLENDA:IO_PENDING id=4 slot=1 tid=1 generation=7",
                  "GLENDA:IO_RETIRED tickets=1 failed=0 zeroed=16384"]
        self.assertEqual(m.authority(lines, "loongarch64", p)["lanes"], [64, 65, 66, 67])
        for key, bad in (("grant=1", "grant=0"), ("bdf=0x68", "bdf=0x20"), ("cpuid=2", "cpuid=0"),
                         ("vector=65", "vector=64"), ("generation=7", "generation=6"),
                         ("failed=0", "failed=1"), ("zeroed=16384", "zeroed=4096")):
            with self.subTest(key=key):
                mutated = "\n".join(lines).replace(key, bad, 1).splitlines()
                self.assertRaises(RuntimeError, m.authority, mutated, "loongarch64", p)
        self.assertRaises(RuntimeError, m.authority, lines[:-1], "loongarch64", p)

    def test_strict(self):
        lines = ["GLENDA:BLK_MSIX policy=prefer grant=0 reason=no-vectors", "GLENDA:ENTRY",
                 "GLENDA:POWER pm1a=0x604 sleep_pa=0x0 sleep_va=0x0",
                 "GLENDA:RESOURCE instance=1 virtio=2 transport=2 bdf=0x20 irq=0 pa=0x8000004000",
                 "GLENDA:IO_RETIRED tickets=0 reads=0 writes=0 flushes=0 vectors=0 waits=0 failed=0 zeroed=0",
                 "GLENDA:FAIL no authorized Q35 block MSI-X"]
        with tempfile.TemporaryDirectory() as tmp:
            log = Path(tmp)/"strict.log"
            for bad in (lines[:-1], lines+["GLENDA:ROOT_READ"], lines+["GLENDA:IO_FALLBACK"],
                        lines+["GLENDA:MOUNT root=2"], lines[:4]+lines[5:]):
                log.write_text("\n".join(bad))
                self.assertRaises(RuntimeError, m.read, Path(tmp), "x86_64", "strict", 4096)

    def test_inputs(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)/"inputs.json"
            path.write_text('{"arch":"x86_64","arch":"loongarch64"}')
            self.assertRaises(RuntimeError, m.replay, Path(tmp))
            path.write_text('{"arch":"x86_64","size":0,"image":"","disk":"","source":"","probe":""}')
            with self.assertRaisesRegex(RuntimeError, "architecture"):
                m.replay(Path(tmp), "loongarch64")
            with self.assertRaisesRegex(RuntimeError, "evidence set"):
                m.replay(Path(tmp), "x86_64")
        for args in ("--replay a --min-free 0", "--report a --replay a", "--report a",
                     "--replay a --arch x86_64 --arch x86_64", "--replay a --image a --image a"):
            with patch.object(sys, "argv", ["test", *args.split()]), contextlib.redirect_stderr(io.StringIO()):
                self.assertRaises(SystemExit, m.main)


if __name__ == "__main__":
    unittest.main()
