import copy
from pathlib import Path
import struct
import tempfile
import unittest

import evidence
import fabric
import private_memory as memory
from test_evidence import fixture


def sample(node):
    lines = ["GLENDA:APP stopped"] if node == 1 else []
    for i, n in enumerate(memory.LENGTHS, 1):
        lines.append(f"GLENDA:APP private node={node} region={i} bytes={n}")
        lines.append(f"GLENDA:MOVE private node={node} sub={i} op=7:{(1<<58)+i} mode=2 "
                     f"parts={(n+memory.FRAGMENT-1)//memory.FRAGMENT} bytes={n} sha256={str(i)*64}")
    if node == 1:
        lines.extend(["GLENDA:MOVE private copied bytes=19136512 entries=2 mode=2", "GLENDA:MOVE decided"])
    else:
        lines.extend(["GLENDA:MOVE staged stopped", "GLENDA:APP resumed"])
    return "\n".join(lines).encode()


class PrivateMemoryTest(unittest.TestCase):
    def test_no_backing_assignment(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            regions = {}
            for i in (1, 2, 3):
                name = root / f"nic{i}"
                with name.open("wb") as f:
                    f.truncate(fabric.NIC)
                regions[i] = dict(path=name, offset=0, size=fabric.NIC)
            d = fabric.Deployment(root, regions, None)
            for i in regions:
                header = struct.unpack_from("<4sIIIQQ", d.manifest(i))
                self.assertEqual(header, (b"GFQ1", 1, 128, 1, i, d.epoch))
                self.assertEqual(d.manifest(i)[80:], bytes(48))
                self.assertNotIn("bar9", " ".join(d.qemu(i)))
                d.install(i, root / str(i), None)
                space = root / str(i) / "etc/glenda/private-space"
                if i == 3:
                    self.assertFalse(space.exists())
                else:
                    self.assertEqual(space.read_bytes(), d.space)
            regions[2] = regions[1]
            with self.assertRaises(ValueError):
                fabric.Deployment(root, regions, None)

    def test_transports(self):
        for mode in (1, 2, 3):
            data, serials = fixture(int(mode != 1), False)
            with self.assertRaisesRegex(ValueError, "placement"):
                evidence.check_fabric(data, serials, int(mode != 1), False, True)
            data["app"].update(participants=[], size=0)
            evidence.check_fabric(data, serials, int(mode != 1), False, True)
            final = copy.deepcopy(data["phases"]["final"])
            if mode > 1:
                for node in final.values():
                    for key, row in node["lanes"].items():
                        row["read"] = row["write"] = int(key.endswith(".1"))
                key = "write" if mode == 2 else "read"
                final["1"]["lanes"]["2.1"][key] += 109 if mode == 2 else 1
                final["2"]["lanes"]["1.1"][key] += 109 if mode == 3 else 1
            memory.check_lanes(final, mode, 108)
            final["2"]["lanes"]["1.1"]["read"] += 1
            with self.assertRaisesRegex(ValueError, "transfer count"):
                memory.check_lanes(final, mode, 108)

    def test_receipts(self):
        a, b = sample(1), sample(2)
        self.assertEqual(memory.verify(a, b, "move", 2)["fragments"], 108)
        for before, after in ((b"region=1", b"region=2"), (b"parts=94", b"parts=93"),
                              (b"mode=2", b"mode=3"), (b"op=7:", b"op=8:"),
                              (b"sha256=1", b"sha256=f"), (b"sha256=1", b"sha256=11"),
                              (b"bytes=16777216", b"bytes=16773120"), (b"sub=2", b"sub=1")):
            with self.subTest(field=before), self.assertRaises(ValueError):
                memory.verify(a, b.replace(before, after), "move", 2)
        with self.assertRaises(ValueError):
            memory.verify(a, b"GLENDA:APP resumed\n" + b, "move", 2)
        with self.assertRaises(ValueError):
            memory.verify(a + b"\nGLENDA:APP joined", b, "move", 2)
        with self.assertRaises(ValueError):
            memory.verify(a.replace(b"1"*64, b"0"*64), b.replace(b"1"*64, b"0"*64), "move", 2)
