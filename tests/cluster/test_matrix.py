import unittest
from types import SimpleNamespace

import matrix
from move_report import check_moves


class WebMatrixTests(unittest.TestCase):
    def rows(self):
        return [
            dict(arch=arch, profile=profile, sendfile=sendfile, web=web,
                 revision="1"*40, kernel="a"*64, concurrency=1, requests_per_client=10,
                 fabric=dict(app=i, linux="b"*64, initrd="c"*64),
                 baseline=dict(rate=1), binary_sha256=arch, config_sha256=sendfile,
                 machine=arch, qemu="TCG")
            for i, (arch, profile, sendfile, web) in enumerate(sorted(matrix.CASES))
        ]

    def test_explicit_rc_opt_in(self):
        with self.assertRaisesRegex(ValueError, "explicit"):
            matrix.launch(SimpleNamespace(profile="both", allow_isolated_rc=False))
        with self.assertRaisesRegex(ValueError, "TLS"):
            matrix.launch(SimpleNamespace(profile="tls", allow_isolated_rc=True))

    def test_mixed_or_incomplete(self):
        rows = self.rows()
        self.assertEqual(matrix.combine(rows, True)["cases"], 32)
        self.assertEqual(matrix.combine(rows[:2], False)["status"], "subset")
        for group in (rows[:-1], rows[1:]+[rows[-1]], rows + rows):
            with self.assertRaises(ValueError):
                matrix.combine(group, True)
        for field, value in (("revision", "2"*40), ("kernel", "d"*64), ("baseline", None),
                             ("concurrency", 2), ("config_sha256", None), ("machine", None),
                             ("fabric", rows[0]["fabric"])):
            with self.subTest(field=field), self.assertRaises(ValueError):
                matrix.combine(rows[:-1] + [{**rows[-1], field: value}], True)


class MovementTests(unittest.TestCase):
    def test_command_and_first_release(self):
        logs = {1: b"", 2: b""}
        for node, methods in ((1, ("61", "52", "7")), (2, ("50", "60", "51", "53", "0522", "7"))):
            for method in methods:
                op = "5:100" if method in ("60", "61") else "5:101"
                key = f"node={node} method={method} op={op}"
                logs[node] += f"GLENDA:MOVE UNKNOWN {key}\n".encode()
                if method == "0522":
                    logs[node] += f"GLENDA:MOVE inspect-start node=2 op={op} generation=2 known=true started=true\n".encode()
                else:
                    logs[node] += f"GLENDA:MOVE reconciled {key}\n".encode()
        a, b = logs.values()
        self.assertEqual(check_moves(a, b, 5), {"mapping": "5:100", "thread": "5:101"})
        for bad in (b.replace(b"started=true", b"started=false"), b+b,
                    b.replace(b"op=5:100", b"op=5:99"), b.replace(b"method=50 ", b"method=53 ")):
            with self.assertRaises((RuntimeError, ValueError)):
                check_moves(a, bad, 5)
