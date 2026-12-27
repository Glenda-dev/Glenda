import unittest

from web_layout import verify


def journals():
    records = [[], []]
    for seq, unmap in ((2, False), (3, True)):
        for i, lines in enumerate(records, 1):
            for step in (["25b", "25d", "25c"] if unmap else ["25b", "25c"]):
                lines.append(f"GLENDA:WEB layout node={i} seq={seq} stage=0x{step}")
        action = "unmap" if unmap else "map"
        records[0].append(f"GLENDA:WEB {action}-published tid=3 ticket={seq} va=0x6000000 bytes=4096 seq={seq}")
    return [("\r\n".join(lines) + "\r\n").encode() for lines in records]


class Layout(unittest.TestCase):
    def test_retired_address_requires_fresh_backing_and_opposite_late_receipts(self):
        a, b = journals()
        proof = b"old=2 new=4 op=11:99 oldOff=4096 newOff=8192 duplicate=1 changed=-5\n"
        a += (b"GLENDA:WEB layout node=1 seq=4 stage=0x25b\n"
              b"GLENDA:WEB layout node=1 seq=4 stage=0x25c\n"
              b"GLENDA:MOVE late-map node=1 method=60 " + proof +
              b"GLENDA:WEB map-published tid=3 ticket=4 va=0x6000000 bytes=4096 seq=4\n")
        b += (b"GLENDA:WEB layout node=2 seq=4 stage=0x25b\n"
              b"GLENDA:MOVE late-map node=2 method=61 " + proof +
              b"GLENDA:WEB layout node=2 seq=4 stage=0x25c\n")
        self.assertEqual(verify(a, b)["replacements"], [
            dict(old=2, new=4, op=[11, 99], offsets=[4096, 8192], methods=[60, 61])])
        for old, new in ((b"11:99", b"11:98"), (b"method=61", b"method=60"),
                         (b"old=2", b"old=3"), (b"changed=-5", b"changed=0")):
            with self.subTest(old=old), self.assertRaises(ValueError):
                verify(a, b.replace(old, new))
        with self.assertRaises(ValueError):
            verify(a.replace(b"8192", b"4096"), b.replace(b"8192", b"4096"))
        with self.assertRaises(ValueError):
            verify(a, b"\n".join(line for line in b.splitlines() if b"late-map" not in line))
        with self.assertRaises(ValueError):
            verify(a, b"\n".join(sorted(b.splitlines())))

    def test_allocation_then_drain(self):
        self.assertEqual(verify(*journals(), required=True), dict(
            allocations=1, removals=1, last_sequence=3, peak_bytes=4096, live_bytes=0, live_extents=0))
        self.assertEqual(verify(b"", b"")["last_sequence"], 1)
        with self.assertRaises(ValueError):
            verify(b"", b"", required=True)

    def test_missing_or_wrong_witness(self):
        a, b = journals()
        for i, log in enumerate([a, b]):
            rows = log.splitlines()
            for k in range(len(rows)):
                trial = [a, b]
                trial[i] = b"\n".join(rows[:k] + rows[k+1:])
                with self.subTest(node=i, omitted=k), self.assertRaises(ValueError):
                    verify(*trial, required=True)
        for old, new in ((b"ticket=3", b"ticket=2"), (b"unmap-", b"map-"),
                         (b"4096 seq=3", b"8192 seq=3"), (b"node=1", b"node=2"),
                         (b"0x6000000", b"0x6000001"), (b"tid=3", b"tid=4")):
            with self.subTest(old=old), self.assertRaises(ValueError):
                verify(a.replace(old, new), b)

    def test_mutually_missing_seal(self):
        def without_seal(log):
            return b"\n".join(row for row in log.splitlines() if b"25d" not in row)
        with self.assertRaises(ValueError):
            verify(*map(without_seal, journals()))
