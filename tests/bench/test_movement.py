"""Recheck paired migration receipts without building or running a guest."""
import hashlib
import json
from pathlib import Path
import tempfile
import unittest

import movement


class MovementReplay(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.folder = Path(temp.name)
        self.meta = dict(pairs=2, rounds=1, cpus=[0, 1, 2, 3], inputs={})
        self.records = {}
        for v, delay in (("old", 50), ("new", 25)):
            exe = v.encode()
            (self.folder/v).write_bytes(exe)
            self.meta["inputs"][v] = dict(fixture="0"*64, revision="b"*40,
                executable=hashlib.sha256(exe).hexdigest(), applied_fix=None)
            for pair in range(2):
                key = f"{pair}-{v}"
                (self.folder/(key+".log")).write_text("PASS\n")
                self.records[key] = []
                for mode, count, waiting in movement.CASES:
                    maps = 0 if mode == "reuse" else 3
                    copied = 19136512 if mode == "private" else 0
                    records = dict(first=1464, reuse=1056, private=19146184)[mode]
                    self.records[key].append(dict(Round=0, Handles=count, Waits=waiting, Mode=mode,
                        TotalNS=99, StopToReleaseNS=delay, LastLookupNS=3, Copied=copied, Maps=maps,
                        Commands=15, CommandBytes=2048, RecordBytes=records))

    def replay(self):
        (self.folder/"inputs.json").write_text(json.dumps(self.meta))
        for name, rows in self.records.items():
            (self.folder/(name+".ndjson")).write_text("".join(json.dumps(r)+"\n" for r in rows))
        return movement.replay(self.folder)

    def test_alternating_order_uses_matching_pair_indices(self):
        self.records["1-new"][0]["StopToReleaseNS"] = 60
        result = self.replay()
        self.assertEqual(len(result["rows"]), 24)
        faster = [v["faster"] for v in result["paired_stop_to_release"]]
        self.assertEqual(faster, [1]+[2]*11)
        self.assertEqual(len(result["receipts"]), 4)

    def test_loss_duplicate_and_malformed_rows(self):
        original = self.records["1-old"]
        for rows in (original[1:], original + original[:1],
                     [{**original[0], "Round": False}, *original[1:]],
                     [{**original[0], "RecordBytes": 1056}, *original[1:]],
                     [{**original[0], "Copied": -1}, *original[1:]],
                     [{**original[0], "StopToReleaseNS": 100}, *original[1:]],
                     [{**original[0], "extra": 1}, *original[1:]]):
            self.records["1-old"] = rows
            with self.assertRaises(ValueError):
                self.replay()

    def test_changed_binary_or_fixture_and_failed_runs(self):
        (self.folder/"new").write_bytes(b"other")
        with self.assertRaisesRegex(ValueError, "executable"):
            self.replay()
        (self.folder/"new").write_bytes(b"new")
        (self.folder/"1-new.log").write_text("PASS\nFAIL\n")
        with self.assertRaisesRegex(ValueError, "incomplete"):
            self.replay()
        self.meta["inputs"]["new"]["fixture"] = "a"*64
        with self.assertRaisesRegex(ValueError, "unpaired"):
            self.replay()
