"""Negative coverage for the paired getdents64 replay."""
from pathlib import Path
import sys
import tempfile
import unittest

# path imports the Alpine console. Do not let the helper directories
# shadow selfhost/test_evidence.py during unittest discovery.
saved_path = sys.path.copy()
try:
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    import dents
    from path import directory_samples
finally:
    sys.path[:] = saved_path


class Replay(unittest.TestCase):
    def test_width_faults_eof_and_counts(self):
        for mode, width, advances, calls in (
            ("baseline", "-22 -22 24 24 24 -9 -9 -22 -14 -20 -20 -9 -9", 12, 536),
            ("candidate", "-22 -22 -22 -22 24 24 24 -22 -22 -20 -20 -9 -9", 0, 80),
        ):
            lines = [f"DENTS_WIDTH {width}", "DENTS_EOF 0 0", f"DENTS_ADVANCED {advances}"]
            lines += [f"DENTS_SAMPLE {case} {trial} 528 {calls} 250"
                      for case in range(2) for trial in range(5)]
            text = "\n".join(lines)
            result = directory_samples(text.encode(), text, mode)
            self.assertEqual(result["width"]["both_high"], 24 if mode == "candidate" else -9)
            self.assertEqual(result["fault_advances"], advances)
            for bad in (lines[1:], lines + lines[:1], lines[:-1], lines + lines[-1:],
                        [lines[0], "DENTS_EOF 0 -22", *lines[2:]],
                        [*lines[:2], "DENTS_ADVANCED 5", *lines[3:]],
                        [*lines[:-1], "DENTS_SAMPLE 1 4 528 100 250"]):
                invalid = "\n".join(bad)
                with self.assertRaises(RuntimeError):
                    directory_samples(invalid.encode(), invalid, mode)
            for i in range(13):
                values = width.split()
                values[i] = "0"
                invalid = text.replace(width, " ".join(values))
                with self.assertRaises(RuntimeError):
                    directory_samples(invalid.encode(), invalid, mode)

    def test_order_and_completeness(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            lines = []
            for arch in ("aarch64", "riscv64", "x86_64"):
                for n, mode in enumerate(("baseline", "candidate", "candidate", "baseline") * 2):
                    pair = str(n // 2 + 1)
                    lines.append(f"{arch} {pair} {mode}")
                    output = root / arch / pair / mode
                    (output / "run").mkdir(parents=True)
                    (output / "run/launch.json").touch()
                    output.with_suffix(".json").touch()
                    output.with_suffix(".log").touch()
            sequence = root / "sequence"
            for bad in (lines[:-1], lines[::-1], lines + lines[:1]):
                sequence.write_text("\n".join(bad))
                with self.assertRaises(RuntimeError):
                    dents.schedule(root)
            sequence.write_text("\n".join(lines))
            self.assertEqual(len(dents.schedule(root)), 24)
            output.with_suffix(".json").unlink()
            with self.assertRaises(RuntimeError):
                dents.schedule(root)

    def test_reuse(self):
        seen = set()
        dents.claim(seen, "serial-1", "command-1")
        for args in (("serial-1", "command-2"), ("serial-2", "command-1")):
            with self.assertRaises(RuntimeError):
                dents.claim(seen, *args)

    def test_summary(self):
        boots = []
        for i, pair in enumerate(dents.ORDER, 1):
            for mode in pair:
                rows = {name: dict(entries=528, calls=536 if mode == "baseline" else 80,
                                   total_ns=[i]*5, median_us_per_entry=i)
                        for name in dents.CASES}
                boots.append(dict(mode=mode, binary="same", serial=str(len(boots)), width={"zero": -22},
                                  fault_advances=12 if mode == "baseline" else 0, results=rows))
        case = dents.summarize(boots)["cases"]["tmpfs"]
        self.assertEqual(case["baseline"]["median_us_per_entry"], 2.5)
        self.assertEqual(case["candidate"]["range_us_per_entry"], [1, 4])
        for bad in (boots[:-1], boots[1:2] + boots[:1] + boots[2:], [dict(boots[0], binary="other")] + boots[1:]):
            with self.assertRaises(RuntimeError):
                dents.summarize(bad)
        boots[0]["results"]["ext4_bin"]["entries"] += 1
        with self.assertRaises(RuntimeError):
            dents.summarize(boots)
        boots[0]["results"]["ext4_bin"]["entries"] -= 1
        with self.assertRaises(RuntimeError):
            dents.summarize([dict(boots[0], width={"zero": 0}), *boots[1:]])


if __name__ == "__main__":
    unittest.main()
