"""Offline policy and batch checks for the OpenSSH file transfer regression."""
from pathlib import Path
from hashlib import sha256
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import sftp


class Transfer(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.work = Path(temp.name)
        self.client = SimpleNamespace(args=[
            "ssh", "-F", "/dev/null", "-o", "StrictHostKeyChecking=yes", "-o",
            "UserKnownHostsFile=private", "-o", "IdentityAgent=none", "-i", "identity",
            "-p", "1234", "root@127.0.0.1"])

    def test_forward(self):
        command = sftp.arguments(self.client)
        self.assertEqual(command[:3], ["sftp", "-b", "-"])
        self.assertEqual(command[3:-3], self.client.args[1:-3])
        self.assertEqual(command[-3:], ["-P", "1234", "root@127.0.0.1"])
        for index, bad in [(-1, "root@example.org"), (4, "StrictHostKeyChecking=no"), (6, "missing")]:
            with self.subTest(index=index), self.assertRaises(RuntimeError):
                args = self.client.args.copy()
                args[index] = bad
                sftp.arguments(SimpleNamespace(args=args))

    def simulate(self, reboot, listing=b"data.bin\n", rc=0):
        with patch.object(sftp.sp, "Popen") as popen:
            child = popen.return_value.__enter__.return_value
            child.communicate.return_value = (listing, b"")
            child.returncode = rc
            (self.work/"download.bin").write_bytes(bytes(range(256)))
            self.assertEqual(sftp.batch(self.client, self.work, reboot), sftp.digest(self.work/"download.bin"))
            return child.communicate.call_args.args[0]

    def test_restart(self):
        first = self.simulate(False)
        self.assertIn(b"@put upload.bin transfer/partial\n@rename transfer/partial transfer/data.bin", first)
        self.assertNotIn(b"@rm", first)
        second = self.simulate(True)
        self.assertNotIn(b"@put", second)
        self.assertIn(b"@get data.bin download.bin\n@rm data.bin\n@cd ..\n@rmdir transfer", second)

    def test_security_trace(self):
        def event(slot, op, a, b, result=0):
            return f"GLENDA:TRACE t={slot} a={op} b=0x{a:x} c=0x{b:x} d=0x{result:x}\n".encode()

        path = "/usr/lib/ssh/sftp-server"
        image = f"GLENDA:IMAGE slot=5 pid=29 kind=0 path={path} detail=\n".encode()
        for arch in sftp.ARCHES:
            root, prctl = (161, 157) if arch == "x86_64" else (51, 167)
            guards = event(4, root, 0, 0) + event(4, prctl, 38, 1) + event(4, prctl, 22, 2)
            disable = event(5, prctl, 4, 0)
            sftp.verify_server(arch, guards + image + disable, path)
            for invalid in (image + disable, guards + disable, guards + disable + image,
                            guards + image + event(4, prctl, 4, 0), guards + image + disable*2,
                            guards + image + event(5, prctl, 4, 0, 2**64 - 22)):
                with self.assertRaises(RuntimeError):
                    sftp.verify_server(arch, invalid, path)

    def test_offline_disk(self):
        data = bytes(sftp.SIZE)
        payload = sha256(data).hexdigest()
        missing = SimpleNamespace(stdout=b"", stderr=b"File not found")
        found = SimpleNamespace(stdout=data, stderr=b"")
        with patch.object(sftp.sp, "run", side_effect=[missing, missing, found, missing, missing]):
            sftp.verify_disk(self.work/"disk", payload, False)
            sftp.verify_disk(self.work/"disk", payload, True)
        with patch.object(sftp.sp, "run", side_effect=[missing, found]), self.assertRaises(RuntimeError):
            sftp.verify_disk(self.work/"disk", payload, True)
        with patch.object(sftp.sp, "run", side_effect=[missing, missing, found]), self.assertRaises(RuntimeError):
            sftp.verify_disk(self.work/"disk", "0"*64, False)

    def test_listing_and_status(self):
        for listing, rc in [(b"", 0), (b"partial\ndata.bin\n", 0), (b"data.bin\n", 1)]:
            with self.assertRaises(RuntimeError):
                self.simulate(False, listing, rc)


if __name__ == "__main__":
    unittest.main()
