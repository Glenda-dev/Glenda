"""Exercise the cluster launch and membership checks without starting QEMU."""
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import run


class TopologyTest(unittest.TestCase):
    @patch("run.subprocess.Popen")
    @patch("run.devices", return_value=[])
    @patch("run.firmware", return_value=["qemu"])
    def test_all_guests(self, firmware, devices, popen):
        popen.return_value.poll.return_value = None
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)
            opts = SimpleNamespace(arch="x86_64", report=root, timeout=1,
                                   workload="membership", web_libc=False, profile=0)
            for phase, n in (("fresh", 1), ("recovered", 4)):
                if n > 1:
                    opts.cpus = n
                (root / phase).mkdir()
                guests = run.Guests(opts, root, phase)
                boot = f"root=0xabc direct_bytes=4096 cpus={n}\r\n".encode()
                for node in run.NODES:
                    guests.start(node)
                    self.assertEqual(firmware.call_args.args[-1], n)
                    online = (f"GLENDA:NODE online id={node} boot={node} leader=2 term=1 "
                              "commit=5 applied=5 version=5 profile=0\n").encode()
                    guests.logs[node].write_bytes(boot + online)
                self.assertEqual(set(guests.online()), set(run.NODES))
                for raw in (online, online + boot, boot * 2 + online,
                            boot.replace(b"cpus=", b"cpus=1") + online):
                    guests.logs[3].write_bytes(raw)
                    with self.assertRaisesRegex(ValueError, "node 3"):
                        guests.online()


class GoMembershipTest(unittest.TestCase):
    def test_receipt_needs_two_started_threads_on_two_cpus(self):
        thread = b"GLENDA:THREAD started tid=3\r\n"
        span = b"GLENDA:NODE_SMP hz=100000000 overlap=15 a=1,3,100,140 b=0,1,125,150\r\n"
        data = (b"root=0xabc direct_bytes=4096 cpus=2\r\n" + thread + span
                + b"GLENDA:NODE go-smp id=1 cpus=2 procs=2\nGLENDA:NODE online id=1\n")
        result = run.check_go_smp(data, 1, 2)
        self.assertEqual(result, dict(cpus=2, hz=100000000, overlap=15,
                                     a=[1, 3, 100, 140], b=[0, 1, 125, 150]))
        for before, after in [(thread, b""), (span, b""), (span, span * 2),
                              (thread + span, span + thread), (b"procs=2", b"procs=1"),
                              (b"b=0,1", b"b=1,1"), (b"b=0,1", b"b=0,3"),
                              (b"125", b"140"), (b"overlap=15", b"overlap=16"),
                              (b"a=1,3", b"a=2,3"), (b"hz=100000000", b"hz=0")]:
            with self.subTest(after=after), self.assertRaises(ValueError):
                run.check_go_smp(data.replace(before, after), "1", 2)

    def test_build_for_both_phases(self):
        import contextlib
        import io
        import json
        import subprocess

        def assemble(cmd, **kwargs):
            image = Path(cmd[cmd.index("--image-dir") + 1]) / "glenda.img"
            image.parent.mkdir()
            image.touch()
            return subprocess.CompletedProcess(cmd, 0, str(image).encode() + b"\n")

        with tempfile.TemporaryDirectory() as scratch:
            top = Path(scratch)
            (top / "root").mkdir()
            opts = SimpleNamespace(root=top / "root", arch="x86_64", report=top, cpus=2,
                                   workload="membership", cold_only=False, transfer=1, web=0,
                                   dev_slice=False, glenda="glenda", debug=False)
            for go_smp in (False, True):
                opts.go_smp = go_smp
                for fresh in (True, False):
                    folder = top / f"{go_smp}-{fresh}"
                    with patch("run.subprocess.run", side_effect=assemble), contextlib.redirect_stdout(io.StringIO()):
                        run.build(opts, {i: dict(Self=i) for i in run.NODES}, folder, fresh)
                    for node in run.NODES:
                        config = folder / f"root-{node}/etc/glenda"
                        self.assertEqual((config / "runtime").read_bytes(),
                                         b"go-cluster-smp-v1\n" if go_smp else b"go-v1\n")
                        self.assertEqual((config / "services").read_bytes(), b"cluster-v1\n")
                        self.assertEqual((config / "node").read_bytes(), bytes([node]))
                        spec = json.loads((config / "node.json").read_text())
                        self.assertEqual(spec.get("GoSMP"), 2 if go_smp else None)
                        self.assertEqual((spec["Fresh"], spec["Workload"], spec["Profile"]),
                                         (fresh, "membership", 0))
