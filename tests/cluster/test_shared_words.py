"""Offline parser fixtures. No guest execution, credentials or network."""
import unittest

from libc_move import verify_shared_words


def evidence(early):
    control = (3 << 54) + 301

    def grant(node):
        return (f"GLENDA:WEB map node={node} pid=3 va=0x6000000 bytes=4096 access=3 offset=4096 shared=1\n"
                f"GLENDA:WEB map node={node} pid=3 va=0x6002000 bytes=4096 access=3 offset=8192 shared=1\n"
                f"GLENDA:WEB shared node={node} waiter=301 control={control} x=4104 y=8204\n")

    a = ("GLENDA:LIBC C4 shared wait X\n" + grant(1) +
         f"GLENDA:WEB shared pair control={control} method=72 phase=2 progress=0\n"
         f"GLENDA:WEB shared pair control={control} method=73 phase=8 progress=1\n"
         f"GLENDA:WEB shared receipt control={control} method=2 serial=304 value=1\n")
    wait = (f"GLENDA:WEB shared receipt control={control} method=1 serial=301 value=3\n"
            "GLENDA:LIBC C4 shared wait resumed\n")
    second = f"GLENDA:WEB shared receipt control={control} method=2 serial=305 value=0\n"
    a += (wait + second if early else second + wait) + "GLENDA:LIBC C3 alien EPERM\n"
    b = grant(2)
    for tid, serial, method in [(3, 301, 1), (4, 302, 3), (4, 303, 2), (4, 304, 2), (4, 305, 2)]:
        b += (f"GLENDA:NGINX registered peer={tid-2} tid={tid} epoch={(2 << 56) | 1} "
              f"serial={serial} target=46 method={method}\n")
    rows = [(4, 302, 3, 4104, 1), (4, 303, 2, 4104, 0), (4, 304, 2, 8204, 1), (4, 305, 2, 8204, 0)]
    rows.insert(3 if early else 4, (3, 301, 1, 4104, 0))
    for tid, serial, method, addr, val in rows:
        b += (f"GLENDA:WEB shared result tid={tid} serial={serial} method={method} "
              f"address={addr} value={val}\n")
    b += ("GLENDA:LIBC C4 shared requeue=1 wake X=0 Y=1 then 0\nGLENDA:WEB pending tcp=1\n"
          "GLENDA:LIBC C4 shared master 42 73 97\nGLENDA:LIBC C8 master resumed\n")
    return a.encode(), b.encode()


class TestSharedWords(unittest.TestCase):
    def test_both_orders(self):
        for early in (True, False):
            row = verify_shared_words(*evidence(early))
            self.assertEqual(row["waiter"], 301)
            self.assertEqual(row["mover"], [302, 303, 304, 305])

    def test_inconsistent_or_missing(self):
        a, b = evidence(False)
        for node, old, new in [
            (1, b"phase=8", b"phase=6"), (1, b"method=72", b"method=73"),
            (1, b"serial=304", b"serial=305"), (1, b"value=3", b"value=0"),
            (1, b"offset=4096", b"offset=8192"), (1, b"shared receipt", b"failed receipt"),
            (2, b"shared node=2", b"shared node=1"), (2, b"serial=302", b"serial=303"),
            (2, b"8204 value=0", b"8204 value=1"), (2, b"42 73 97", b"42 73 17"),
            (2, b"peer=1", b"peer=2"), (2, b"tid=3 serial=301", b"tid=4 serial=301"),
        ]:
            with self.subTest(node=node, field=old), self.assertRaises((ValueError, RuntimeError)):
                verify_shared_words(a.replace(old, new) if node == 1 else a,
                                    b.replace(old, new) if node == 2 else b)
        with self.assertRaises(RuntimeError):
            verify_shared_words(a + b"GLENDA:WEB shared receipt ", b)
