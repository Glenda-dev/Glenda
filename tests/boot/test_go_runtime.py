"""Host-only checks for the versioned boot diagnostic transcript."""
import unittest

from go_runtime import EVENTS, MARKERS, verify

INDEX = "1" * 64
TIMING = " n=1000 ticks=1000 p50=1 p99=1 p999=1 max=1"


class DiagnosticTranscript(unittest.TestCase):
    @staticmethod
    def serial(events):
        lines = []
        for event in events:
            if event == "GLENDA:GO_ID":
                event += " machine=183 index=" + INDEX
            if event.startswith("GLENDA:GO_METRIC "):
                event += TIMING
            if event.startswith("GLENDA:GO_RETIRE "):
                event += " tables=65536 scrubbed=3276800"
            lines.append(event)
        return ("Glenda boot cpus=1\r\n" + "\r\n".join(lines) + "\r\n").encode()

    def test_complete(self):
        metrics = verify(self.serial(MARKERS), "aarch64", INDEX)
        self.assertEqual([m["kind"] for m in metrics], ["immediate", "suspend", "gc"] * 2)

    def test_legacy_is_explicit(self):
        for version, events in EVENTS.items():
            verify(self.serial(events), "aarch64", INDEX, version=version)
            for other in EVENTS:
                if version != other:
                    with self.assertRaises(RuntimeError):
                        verify(self.serial(events), "aarch64", INDEX, version=other)

    def test_retirement_footprint(self):
        serial = self.serial(MARKERS)
        for before, after in [(b"tables=65536", b"tables=69632"),
                              (b"tables=65536", b"tables=65535"),
                              (b"scrubbed=3276800", b"scrubbed=0"),
                              (b"generation=16", b"generation=15")]:
            with self.assertRaises(RuntimeError):
                verify(serial.replace(before, after, 1), "aarch64", INDEX)

    def test_changed_identity_or_timing(self):
        serial = self.serial(MARKERS)
        for before, after in [(b"gc=2", b"gc=0"), (b"repark=1", b"repark=0"),
                              (b"threads=2", b"threads=1"), (b"progress=1", b"progress=0"),
                              (b"tls=2", b"tls=1"), (b"result=42", b"result=11"),
                              (b"tls=1", b"tls=0"), (b"drained=1", b"drained=0"),
                              (b"machine=183", b"machine=62"), (INDEX.encode(), b"2"*64),
                              (b"n=1000", b"n=999"), (b"ticks=1000", b"ticks=500"),
                              (b"p999=1", b"p999=2"), (b"p50=1", b"p50=0"),
                              (b"replies=1", b"replies=2"), (b"guards=3", b"guards=2"),
                              (b"shadow=2", b"shadow=1"), (b"resume=1", b"resume=0")]:
            with self.subTest(before=before), self.assertRaises(RuntimeError):
                verify(serial.replace(before, after, 1), "aarch64", INDEX)

    def test_incomplete_or_replayed(self):
        for i, event in enumerate(MARKERS):
            with self.subTest(event=event):
                with self.assertRaises(RuntimeError):
                    verify(self.serial(MARKERS[:i] + MARKERS[i+1:]), "aarch64", INDEX)
                with self.assertRaises(RuntimeError):
                    verify(self.serial(MARKERS + (event,)), "aarch64", INDEX)

    def test_bad_order_or_failure(self):
        for events in [MARKERS[::-1], MARKERS + ("GLENDA:FAIL late",),
                       MARKERS + ("GLENDA:MODULE execution",),
                       MARKERS + ("GLENDA:GO_RETURN result=41 release=1",)]:
            with self.assertRaises(RuntimeError):
                verify(self.serial(events), "aarch64", INDEX)


if __name__ == "__main__":
    unittest.main()
