"""Synthetic serial evidence only. No guest, package cache or network."""
from pathlib import Path
import tempfile
import unittest

import check


def trace(nr, a, b, result, slot=3):
    return f"GLENDA:TRACE t={slot} a={nr} b={a:#x} c={b:#x} d={result % 2**64:#x}\n".encode()


def fixture(arch):
    library = "a"*64
    raw = b"/ # "
    rows, inputs = [], []
    for i, (cmd, marker) in enumerate(check.commands(arch, library)):
        tag = f"G_{i:010x}"
        data = cmd + r"""; printf '\n%s=%s\n' """ + tag + ' "$?"\n'
        inputs.append(dict(data=data, offset=len(raw)))
        output = data.encode()
        if cmd.startswith("apk --no-network"):
            output += b"(1/1) Installing liburing (2.15-r0)\nOK: 12 MiB\n"
        if cmd.startswith(check.PROBE):
            output += b"GLENDA:IMAGE slot=3 pid=5 kind=0 path=/liburing-probe detail=\n"
            output += trace(425, 4, 0x123, -22) + trace(425, 4, 0x123, 4)
            output += trace(427, 4, 0, -38) + trace(426, 4, 1, 1) * 12
            output += trace(3 if arch == "x86_64" else 57, 4, 0, 0)
        if marker:
            output += marker.encode()+b"\n"
        output += f"\n{tag}=".encode()
        rows.append(dict(command=cmd, exit=0, output=check.clean(output).decode()))
        raw += output + b"0\n/ # "
    inputs.append(dict(data="exit 0\n", offset=len(raw)+8))
    raw += trace(57, 3, 0, 0) + b"exit 0\nGLENDA:FLUSH status=0\nGLENDA:ENVIRONMENT_REAPED\n"
    return library, raw, inputs, rows


class LiburingTests(unittest.TestCase):
    def test_spanning_trace_before_exit(self):
        for arch in check.LOCK:
            with self.subTest(arch=arch):
                check.check_session(arch, *fixture(arch))

    def test_wrong_or_missing_syscall(self):
        for old, new in ((trace(425, 4, 0x123, -22), b""),
                         (trace(427, 4, 0, -38), trace(427, 4, 0, 0)),
                         (trace(426, 4, 1, 1), trace(426, 4, 1, 1, slot=5)),
                         (trace(426, 4, 1, 1), trace(426, 4, 1, 0)),
                         (trace(57, 4, 0, 0), b"")):
            library, raw, inputs, rows = fixture("aarch64")
            # Keep the input offsets and cleaned command log unchanged.
            raw = raw.replace(old, new.ljust(len(old), b"\r"), 1)
            with self.subTest(old=old), self.assertRaises(RuntimeError):
                check.check_session("aarch64", library, raw, inputs, rows)

    def test_tampered_evidence(self):
        for old, new in (("2.15-r0)", "2.16-r0)"), ("a"*64, "b"*64),
                         (": OK", ": NO"), (check.MARKER, "x"*len(check.MARKER)),
                         ("FLUSH status=0", "FLUSH status=1"), ("exit 0", "exit 1")):
            library, raw, inputs, rows = fixture("x86_64")
            for row in rows:
                row["output"] = row["output"].replace(old, new)
            with self.subTest(old=old), self.assertRaises(RuntimeError):
                check.check_session("x86_64", library, raw.replace(old.encode(), new.encode()), inputs, rows)

    def test_offline_rejects_changed_apk_before_extraction(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            pkg = root / "main/riscv64" / check.APK
            pkg.parent.mkdir(parents=True)
            pkg.write_bytes(b"changed")
            with self.assertRaisesRegex(RuntimeError, "APK digest"):
                check.build("riscv64", root, root, True)


if __name__ == "__main__":
    unittest.main()
