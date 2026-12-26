"""Synthetic interleavings of raw syscall traces and shell input boundaries."""
import unittest

from console import clean_interval, command_interval


class CommandIntervalTests(unittest.TestCase):
    trace = b"GLENDA:TRACE t=1 a=64 b=0xa c=0x5678 d=0x4\r\n"
    shell = b"apk update\r\nv3.25.1 ok\r\nG_0123456789=0\r\n/ # "

    def interval(self, left, right, first, last):
        raw = b"/ # " + left + self.shell + right + b"next"
        rows = [dict(offset=len(b"/ # ")+first,
                     data="apk update; printf '\\n%s=%s\\n' G_0123456789 \"$?\"\n"),
                dict(offset=len(b"/ # ")+len(left)+len(self.shell)+last, data="next")]
        return command_interval(rows, raw, "apk update")

    def test_trace_across_either_boundary(self):
        for i in range(len(self.trace)+1):
            with self.subTest(cut=i):
                text, status = self.interval(self.trace, self.trace, i, len(self.trace)-i)
                self.assertEqual(text, self.shell.replace(b"\r", b"").decode())
                self.assertEqual(status[1], "0")

    def test_do_not_strip_ordinary_or_incomplete_trace_output(self):
        first = b"GLENDA:TRACE t=1 a=64 b=0xa c=bad d=0x4\n"
        last = b"GLENDA:TRACE t=1 a=64"
        text, _ = self.interval(first, last, first.index(b"d="), len(last))
        self.assertTrue(text.startswith("d=0x4\n"))
        self.assertTrue(text.endswith(last.decode()))

    def test_exit_cannot_come_from_outside_the_interval(self):
        self.shell = b"apk update\r\n"
        with self.assertRaisesRegex(RuntimeError, "command exit"):
            self.interval(self.trace, self.trace+b"G_0123456789=0\n", 0, 10)

    def test_exit_after_partial_trace(self):
        shutdown = b"exit 0\r\nGLENDA:ENVIRONMENT_REAPED\r\n"
        for i in range(len(self.trace)+1):
            self.assertEqual(clean_interval(self.trace + shutdown, i), shutdown.replace(b"\r", b""))
        self.assertEqual(clean_interval(self.trace, 3, 8), b"")
        self.assertEqual(clean_interval(b"abpartial", 2), b"partial")
        with self.assertRaisesRegex(RuntimeError, "invalid serial interval"):
            clean_interval(self.trace, -1)

    def test_cursor_report_split_at_prompt(self):
        for sequence in (b"\x1b[6n", b"\x1b[?25h", b"\x1b[12;34H"):
            for i in range(len(sequence)+1):
                raw = b"/ # " + sequence + b"uname -m"
                self.assertEqual(clean_interval(raw, 0, i+4), b"/ # ")
                self.assertEqual(clean_interval(raw, i+4), b"uname -m")
        self.assertEqual(clean_interval(b"\x1b[6", 1), b"[6")
