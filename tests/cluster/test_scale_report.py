from hashlib import sha256
import io
from pathlib import Path
import tempfile
import unittest

import scale_report as report
import serial_clock
import movement_matrix


def recording(markers, times):
    data = b""
    samples = []
    for line, stamp in zip(markers.values(), times, strict=True):
        data += line + b"\r\n"
        samples.append([len(data), stamp])
    return data, dict(samples=samples, sha256=sha256(data).hexdigest())


class ScaleEvidence(unittest.TestCase):
    def test_isolated_grant_is_explicit(self):
        for work, lengths in (("shared", (12, 36)), ("private", (12, 36)), ("scale", (16, 32)),
                              ("admission", (0, 8))):
            for rc, size in enumerate(lengths):
                if not size:
                    with self.assertRaises(ValueError):
                        list(movement_matrix.trials(work, False))
                    continue
                entries = list(movement_matrix.trials(work, rc))
                self.assertEqual(len(entries), size)
                self.assertEqual(len({name for name, _ in entries}), size)
                for _, flags in entries:
                    mode = int(flags[flags.index("--transfer") + 1])
                    self.assertEqual("--allow-isolated-rc" in flags, mode in (2, 3))
                    self.assertEqual("--profile" in flags, mode in (2, 3))
                    self.assertNotIn("--dev-slice", flags)
                    if not rc:
                        self.assertEqual(mode, 1)

    def test_serial(self):
        data = b"first\n" + b"_" * 65537 + b"\r\nlast"
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "serial"
            clock = serial_clock.SerialClock(io.BytesIO(data), path).finish(path)
            self.assertEqual(path.read_bytes(), data)
        markers = dict(start=b"first", end=b"last")
        times = serial_clock.events(data, clock, markers)
        self.assertLessEqual(times["start"], times["end"])
        with self.assertRaises(ValueError):
            serial_clock.events(data + b"x", clock, markers)
        clock["samples"][0][0] += 1
        with self.assertRaises(ValueError):
            serial_clock.events(data, clock, markers)

    def test_target_dispatch(self):
        a, ca = recording(report.SOURCE, [1, 4, 7, 9, 10, 12, 18])
        b, cb = recording(report.TARGET, [11, 13, 14, 16, 20])
        clocks = {"1": ca, "2": cb}
        result = report.timing(a, b, clocks)
        self.assertEqual(result["stop_to_dispatch"], 4)
        self.assertEqual(result["stop_to_user_effect"], 6)
        self.assertEqual(result["after_drain_to_stop"], 1)
        for index, timestamp in ((2, 8), (3, 13), (4, -1)):
            cb["samples"][index][1], old = timestamp, cb["samples"][index][1]
            with self.assertRaises(ValueError):
                report.timing(a, b, clocks)
            cb["samples"][index][1] = old

    def test_bytes(self):
        b = (b"GLENDA:MOVE traffic node=2 commands=7 command_bytes=844 record_bytes=0\n"
             b"GLENDA:MOVE sent node=2 method=7 count=2\n"
             b"GLENDA:MOVE sent node=2 method=52 count=2\n"
             b"GLENDA:MOVE sent node=2 method=61 count=3\n")
        self.assertEqual(report.traffic(b, 2, 0)["commands"], 7)
        for change in (b.replace(b"844", b"840"), b.replace(b"52", b"53"), b + b.splitlines(True)[-1],
                       b.replace(b"count=2", b"count=3"), b.replace(b"record_bytes=0", b"record_bytes=1")):
            with self.assertRaises(ValueError):
                report.traffic(change, 2, 0)

    def test_peer_and_table(self):
        d = b"d" * 64
        b = (b"GLENDA:HANDLES installed node=2 aliases=100000 fixed=3 digest=" + d + b" elapsed_ns=21\n"
             b"GLENDA:HANDLES cut node=2 from=7 to=9 total=100003 digest=" + d + b" elapsed_ns=4\n"
             b"GLENDA:HANDLES bind node=2 protocol=3 elapsed_ns=22\n"
             b"GLENDA:HANDLES bind node=2 protocol=4 elapsed_ns=25\n")
        self.assertEqual(report.handles(b, 2, 100000, [7, 9])["cut_ns"], 4)
        for change in (b.replace(d, b"e" * 64, 1), b.replace(b"from=7", b"from=3"),
                       b.replace(b"protocol=4", b"protocol=3"), b.replace(b"100003", b"100002")):
            with self.assertRaises(ValueError):
                report.handles(change, 2, 100000, [7, 9])
