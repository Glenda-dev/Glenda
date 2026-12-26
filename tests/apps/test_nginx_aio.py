"""Synthetic command boundaries and AIO results. No guest boot required."""
import unittest

from web_summary import aio_evidence
from nginx_static import SIZE, PART


class AIOTests(unittest.TestCase):
    def test_aio_evidence(self):
        command = r'''sh /root/nginx_static.sh aio; printf '\n%s=%s\n' G_0123456789 "$?"'''
        for arch in ('x86_64', 'riscv64', 'aarch64', 'loongarch64'):
            setup, destroy, submit, get, send = ((206, 207, 209, 208, 40) if arch == 'x86_64'
                                                 else (0, 1, 2, 4, 71))

            def trace(nr, rc, first=7, second=1, slot=4):
                return (f'GLENDA:TRACE t={slot} a={nr} b={first:#x} c={second:#x} d={rc:#x}\n'
                        .encode())

            before = trace(send, 8192)
            after = trace(setup, 0, 32)
            init = trace(setup, 0, 32)
            read = trace(1006, SIZE, second=0)
            work = read + trace(submit, 1) + trace(1006, PART, second=0) + trace(submit, 1)
            drain = trace(get, 2)
            release = trace(1005, 1, second=0)
            exit_ok = trace(1003, 4321, first=79, second=0)
            end = release + exit_ok
            marker = b'nginx-static-responses-ok\nnginx-aio-ok\nG_0123456789=0\n'

            def replay(body):
                raw = before + body + after
                inputs = [dict(offset=len(before), data=command + '\n'),
                          dict(offset=len(before)+len(body), data='sync\n')]
                return aio_evidence(arch, inputs, raw)

            good = init + work + drain + end + marker
            self.assertEqual(replay(good), dict(io_setup=1, depth=32, io_submit=2,
                                               io_getevents=1, completed=2, pread_bytes=SIZE+PART,
                                               io_destroy=0, released_on_exit=1))
            explicit = replay(good.replace(release, trace(destroy, 0)))
            self.assertEqual((explicit['io_destroy'], explicit['released_on_exit']), (1, 0))
            for bad in (good.replace(init, trace(setup, 2**64-38, 32)),
                        good.replace(init, trace(setup, 0, 16)),
                        good.replace(work, trace(submit, 0)),
                        good.replace(work, trace(submit, 1, slot=6)),
                        good.replace(read, trace(1006, SIZE - 1, second=0)),
                        good.replace(read, trace(1006, SIZE, second=1)),
                        good.replace(read, trace(1006, SIZE, second=0, slot=6)),
                        good.replace(read, read+trace(1004, 0)),
                        good.replace(drain, trace(get, 2, first=8)),
                        good.replace(drain, trace(get, 1)), good.replace(drain, trace(get, 3)),
                        good.replace(release, b''), good.replace(release, trace(destroy, 2**64-22)),
                        good.replace(release, trace(1005, 2, second=0)),
                        good.replace(release, trace(1005, 1, second=1)),
                        good.replace(release, trace(1005, 1, first=8, second=0)),
                        good.replace(exit_ok, b''), good.replace(exit_ok, trace(1003, 0, second=256)),
                        good.replace(end, end*2), good.replace(init, init+before),
                        good.replace(marker, b''), good.replace(b'=0\n', b'=1\n')):
                with self.assertRaises(RuntimeError):
                    replay(bad)


if __name__ == '__main__':
    unittest.main()
