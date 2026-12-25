"""Host-only checks for the boot diagnostic transcript."""
import unittest

from go_runtime import MARKERS, verify


class DiagnosticTranscript(unittest.TestCase):
    @staticmethod
    def serial(events):
        return ("Glenda boot cpus=1\r\n" + "\r\n".join(events) + "\r\n").encode()

    def test_complete(self):
        verify(self.serial(MARKERS))

    def test_incomplete_or_replayed(self):
        for i, event in enumerate(MARKERS):
            with self.subTest(event=event):
                with self.assertRaises(RuntimeError):
                    verify(self.serial(MARKERS[:i] + MARKERS[i+1:]))
                with self.assertRaises(RuntimeError):
                    verify(self.serial(MARKERS[:i] + MARKERS[i:] + (event,)))

    def test_bad_order_or_failure(self):
        for events in [MARKERS[::-1], MARKERS + ("GLENDA:FAIL late",),
                       MARKERS + ("GLENDA:MODULE execution",),
                       MARKERS + ("GLENDA:GO_RETURN result=41 release=1",)]:
            with self.assertRaises(RuntimeError):
                verify(self.serial(events))


if __name__ == "__main__":
    unittest.main()
