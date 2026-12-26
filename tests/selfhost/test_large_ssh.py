"""Exercise the five large-volume phases using synthetic, offline evidence."""
from contextlib import redirect_stdout
import io
import json
from pathlib import Path
import signal
import subprocess
import tempfile
import unittest
from unittest.mock import patch

import large_ssh as driver


def fsck(arch, size):
    return f"""e2fsck 1.47.4 (6-Mar-2025)
Pass 1: Checking inodes, blocks, and sizes
Pass 2: Checking directory structure
Pass 3: Checking directory connectivity
Pass 4: Checking reference counts
Pass 5: Checking group summary information
alp-{arch}: 925/{size*65536} files (0.4% non-contiguous), 93000/{size*262144} blocks
""".encode()


class LargeSSH(unittest.TestCase):
    def exercise(self, arch="aarch64", size=4, *, diagnostic=None, edit=None):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder).resolve()
            output = root / arch
            output.mkdir()
            image = root / "glenda.img"
            image.write_bytes(b"boot")
            disk = root / "root.ext4"
            payload, marker = b"x"*65537, b"m"*32
            replies = iter([(37, arch.encode()+b"\n"+payload, b"done"),
                            (255, b"replaced\n", b"SSH cleanup check failed. Guest stopped cleanly.\n"),
                            (255, b"", b"SSH refused existing authorization. Guest stopped cleanly.\n")])
            original_digest = driver.digest

            def launch(args, *, stdout, check, env, **kwargs):
                self.assertTrue(check)
                self.assertEqual(env["LC_ALL"], "C")
                if args[0] == "e2fsck":
                    self.assertEqual(args, ["e2fsck", "-fn", disk])
                    data = fsck(arch, size)
                    stdout.write(edit(data) if edit else data)
                else:
                    self.assertEqual(args[-5:], ["--linux", "--size", str(size), "--output", disk])
                    with disk.open("xb") as stream:
                        stream.truncate(size << 30)
                    stdout.write(f"gpgv: Good signature\ndropbear=2026.95-r0\n{arch} {size} GiB staged fsck passed\n".encode())

            def execute(args, data):
                self.assertIn("--persist", args)
                self.assertEqual(args[args.index("--memory-mib")+1], str((4+size*2)*1024))
                code, out, err = next(replies)
                if diagnostic and diagnostic[0] == bool(data) and code == 255:
                    err = diagnostic[1]
                return subprocess.CompletedProcess(args, code, out, err)

            reads = [b"P:busybox\n", b"", b"", b"P:dropbear\nV:2026.95-r0\n", payload,
                     b"", payload, marker, b"", marker]
            log = root / f"{arch}.log"
            with patch.object(driver.sp, "run", side_effect=launch), \
                    patch.object(driver, "execute", side_effect=execute), \
                    patch.object(driver, "interactive") as terminal, \
                    patch.object(driver, "inspect", side_effect=reads), \
                    patch.object(driver.os, "urandom", side_effect=[payload, marker]), \
                    patch.object(driver, "digest", side_effect=lambda p: "f"*64 if p == disk else original_digest(p)), \
                    log.open("w") as stream, redirect_stdout(stream):
                report = driver.run(arch, root, output, root, size)
                print(arch, "SSH refusal and cleanup passed")
            snapshot, interrupt = terminal.call_args_list
            self.assertNotIn("--persist", snapshot.args[0])
            self.assertIn("--persist", interrupt.args[0])
            self.assertEqual(interrupt.kwargs, dict(stop=signal.SIGTERM))
            (output / "report.json").write_text(json.dumps(report))
            driver.cli_summary.large_case(root, arch, driver.digest(image), size)

    def test_reports_replay(self):
        for arch in driver.cli_summary.ARCHES:
            for size in (4, 6, 8):
                with self.subTest(arch=arch, size=size):
                    self.exercise(arch, size)

    def test_zero_exit_is_insufficient_for_fsck(self):
        for edit in (lambda data: b"", lambda data: data + b"Warning: skipping journal recovery\n",
                     lambda data: fsck("riscv64", 4), lambda data: fsck("aarch64", 6),
                     lambda data: data.replace(b"Pass 4:", b"Pass 3:")):
            with self.assertRaises((RuntimeError, ValueError)):
                self.exercise(edit=edit)

    def test_unrelated_255_is_not_refusal(self):
        for replacement in (True, False):
            for message in (b"SSH unavailable\n", b"SSH setup, transport or shutdown failed\n",
                            b"QEMU exited before SSH cleanup completed\n"):
                with self.assertRaises(RuntimeError):
                    self.exercise(diagnostic=(replacement, message))

    def test_zero_exit_debugfs_lookup(self):
        banner = b"debugfs 1.47.4 (6-Mar-2025)\n"
        absent = b"/root/.ssh: File not found by ext2_lookup \n"
        with patch.object(driver.sp, "run") as launch:
            result = launch.return_value
            result.stdout = b""
            result.stderr = banner + absent
            driver.inspect(Path("dummy"), "stat /root/.ssh", missing=True)
            for error in (b"", banner, banner+b"I/O error\n", banner+b"I/O error\n"+absent, banner+b"/bad"+absent):
                result.stderr = error
                with self.assertRaises(RuntimeError):
                    driver.inspect(Path("dummy"), "stat /root/.ssh", missing=True)
                with self.assertRaises(RuntimeError):
                    driver.inspect(Path("dummy"), "cat /lib/apk/db/installed")


if __name__ == "__main__":
    unittest.main()
