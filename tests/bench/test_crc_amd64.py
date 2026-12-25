"""Offline checks for the retained AMD64 CRC evidence."""
import json
import unittest
from copy import deepcopy
from pathlib import Path
from tempfile import TemporaryDirectory

import crc_amd64 as crc


class Evidence(unittest.TestCase):
    data = json.loads((crc.DOC / "crc-amd64.json").read_text(), object_pairs_hook=crc.unique)

    def test_reference(self):
        crc.validate(self.data)
        self.assertIn("39.85 | 375.3 | 375 |", crc.render(self.data))
        self.assertIn("546 | 10377 | 50063 |", crc.render(self.data, True))

    def test_bad_samples(self):
        for bad in ([], [[1, 0]] * 5, [[1, True]] * 5, [[1, float("inf")]] * 5):
            obj = deepcopy(self.data)
            obj["early"]["host"]["samples"]["hard"]["bitmap"] = bad
            with self.assertRaises(ValueError):
                crc.validate(obj)

    def test_selection_and_fields(self):
        for name in crc.RUNS:
            obj = deepcopy(self.data)
            obj["runs"][name]["hardware"][0] ^= 1
            with self.assertRaises(ValueError):
                crc.validate(obj)
        obj["runs"] = self.data["runs"]
        obj["tools"]["extra"] = "unexpected"
        with self.assertRaises(ValueError):
            crc.validate(obj)
        with self.assertRaises(ValueError):
            json.loads('{"a":1,"a":2}', object_pairs_hook=crc.unique)

    def test_import(self):
        lines = []
        for name, run in self.data["runs"].items():
            for flag in run["hardware"]:
                for test in ("TestSelectedCRC", "TestLeafSnapshot"):
                    lines.append("=== RUN   " + test)
                    if test == "TestSelectedCRC":
                        lines.append(f"    check_test.go:13: hardware={flag}")
                    lines.append("--- PASS: " + test + " (0.00s)")
            if "samples" in run:
                lines.extend(["goos: linux", "goarch: amd64", "pkg: glenda/target/crc-amd64.abcdefgh",
                              "cpu: " + run["cpu"], "BenchmarkSelection"])
                for mode, group in run["samples"].items():
                    lines.append("BenchmarkSelection/" + mode)
                    for i, (case, rows) in enumerate(group.items()):
                        label = f"BenchmarkSelection/{mode}/{case}"
                        lines.append(label)
                        tail = " 1.00 MB/s 0 B/op 0 allocs/op" if i < 5 else ""
                        lines.extend(f"{label} {n} {ns} ns/op{tail}" for n, ns in rows)
            lines.append("PASS")
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "input"
            raw = "\n".join(lines)
            path.write_text(raw)
            result = crc.parse(path, self.data["tools"])
            self.assertEqual(result["runs"], self.data["runs"])
            self.assertNotIn("abcdefgh", json.dumps(result))
            for bad in (raw + "\nextra", raw[:-5], raw.replace("abcdefgh", "abcdefgh" + "X", 1),
                        raw.replace("abcdefgh", "12345678", 1), raw.replace("ns/op", "s/op", 1)):
                path.write_text(bad)
                with self.assertRaises(ValueError):
                    crc.parse(path, self.data["tools"])
