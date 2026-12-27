"""Offline fault evidence checks, without QEMU."""
import importlib.util
import os
from pathlib import Path
import shutil
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location("debian_faults", Path(__file__).with_name("faults.py"))
f = importlib.util.module_from_spec(spec)
spec.loader.exec_module(f)


class FaultTests(unittest.TestCase):
    def test_arch_ram_and_debugger(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            for arch in f.c.ARCH:
                for mib, ram in ((256, 2048), (512, 3072), (4096, 10240)):
                    cmd = ["qemu-system-"+arch, "-m", str(ram),
                           "if=pflash,format=raw,file=/tmp/"+arch+"-vars.fd",
                           "-smp", "1", "-S", "-gdb", "unix:/tmp/cut/gdb,server=on,wait=off"]
                    record = dict(arch=arch, uefi=f.media.PLATFORMS[arch][1], command=cmd)
                    f.c.record(folder/"launch.json", record)
                    f.verify_launch(folder, arch, mib << 20, True)
                    for size, debugger in ((mib << 20, False), (1024 << 20, True)):
                        with self.assertRaises(RuntimeError):
                            f.verify_launch(folder, arch, size, debugger)
                    cmd[3] = "if=pflash,format=raw,file=/tmp/wrong-vars.fd"
                    f.c.record(folder/"launch.json", record)
                    with self.assertRaises(RuntimeError):
                        f.verify_launch(folder, arch, mib << 20, True)

    @unittest.skipUnless(all(shutil.which(cmd) for cmd in ("mke2fs", "debugfs", "e2fsck")),
                         "requires e2fsprogs")
    def test_sparse_pressure(self):
        with tempfile.TemporaryDirectory() as tmp:
            for mib in (512, 4096):
                disk = Path(tmp)/str(mib)
                f.sp.run(["mke2fs", "-q", "-t", "ext4", "-b", "4096", "-J", "size=16",
                          "-G", "2", "-i", "16384", "-L", "deb-x86_64",
                          "-O", "^orphan_file,^metadata_csum_seed", disk, f"{mib}M"],
                         stdout=f.sp.DEVNULL, check=True)
                f.c.debug(disk, "mkdir /var", True)
                f.c.debug(disk, "mkdir /var/tmp", True)
                before = disk.stat().st_blocks
                f.seed(disk, "blocks")
                self.assertLess((disk.stat().st_blocks-before)*512, 8 << 20)
                self.assertGreater(f.resources(disk)["inodes"], 1024)
                f.c.check_fs(disk, disk.parent/"fsck.log")

    def test_sparse_replay_with_trailing_hole(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            base, disk = folder/"base", folder/"layer"
            with base.open("wb") as stream:
                stream.truncate(8*f.CHUNK)
            (folder/"interrupted.delta").write_bytes(bytes(8*4))
            disk.touch(mode=0o600)
            opts = SimpleNamespace(disk=base, replay=True, case="journal")
            self.assertEqual(f.snapshot(opts, disk, folder, "interrupted"), f.c.digest(base))
            self.assertEqual(disk.stat().st_size, 8*f.CHUNK)
            self.assertLess(disk.stat().st_blocks*512, f.CHUNK)

    def test_reconstruct_private_delta(self):
        with tempfile.TemporaryDirectory() as tmp:
            folder = Path(tmp)
            base, disk = folder/"base", folder/"layer"
            data = os.urandom(f.CHUNK)
            base.write_bytes(data + bytes(f.CHUNK))
            disk.write_bytes(data + b"x"*f.CHUNK)
            disk.chmod(0o600)
            opts = SimpleNamespace(disk=base, replay=False, case="journal")
            expected = f.snapshot(opts, disk, folder, "interrupted")
            disk.write_bytes(b"bad")
            opts.replay = True
            with patch.object(f.c,"check_fs") as fsck:
                self.assertEqual(f.snapshot(opts, disk, folder, "interrupted"), expected)
                fsck.assert_not_called()
            self.assertEqual(base.read_bytes(), data + bytes(f.CHUNK))
            delta = folder/"interrupted.delta"
            with delta.open("ab") as stream:
                stream.write(b"extra")
            with self.assertRaisesRegex(RuntimeError, "trailer"):
                f.snapshot(opts, disk, folder, "interrupted")

    def test_reboot_requirements(self):
        info = dict(fixture=dict(version="2.10-5"))
        for case in f.CASES:
            names = [row[0] for row in f.reboot(case,"token",info,"digest")]
            self.assertEqual(names[-2:], ["audit", "sync"])
            self.assertEqual("configure" in names, case == "install")
            self.assertEqual("absent" in names, case in ("blocks","inodes"))
            self.assertEqual("unchanged" in names, case != "install")
            self.assertEqual("replay" in names, case == "journal")

    def test_pause_cannot_match_echo(self):
        self.assertNotIn("TRIAL_PAUSED", f.trial("install","token"))


if __name__ == "__main__":
    unittest.main()
