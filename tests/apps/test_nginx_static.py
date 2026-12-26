"""Host-only protocol and evidence rejection checks, without launching a VM."""
from io import BytesIO
import unittest
from unittest.mock import patch

import nginx_static as client
from nginx_static import SIZE, PART, FIRST, LAST
from web_summary import static_evidence


class StaticTests(unittest.TestCase):
    def setUp(self):
        self.data = client.random.Random(17).randbytes(SIZE)
        self.responses = [
            b'HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nETag: "x"\r\n'
            + f'Content-Length: {SIZE}\r\n\r\n'.encode() + self.data,
            b'HTTP/1.1 206 Partial Content\r\nETag: "x"\r\n'
            + f'Content-Range: bytes {FIRST}-{LAST}/{SIZE}\r\nContent-Length: {PART}\r\n\r\n'.encode()
            + self.data[FIRST:LAST+1],
            b'HTTP/1.1 304 Not Modified\r\nETag: "x"\r\n\r\n',
        ]

    def replay(self, responses):
        with patch.object(client, 'request', side_effect=list(map(BytesIO, responses))) as get, \
                patch.object(client.time, 'sleep'):
            client.exercise(self.data)
            self.assertEqual(get.call_args_list[1].args[-1], f'Range: bytes={FIRST}-{LAST}\r\n')
            self.assertEqual(get.call_args_list[2].args[-1], 'If-None-Match: "x"\r\n')

    def test_responses(self):
        self.replay(self.responses)
        full, part, same = self.responses
        for rows in ((full[:-1], part, same), (full, part + b'x', same),
                     (full, part.replace(b'206', b'200', 1), same),
                     (full, part.replace(b'4093-', b'4094-', 1), same),
                     (full, part[:-PART] + self.data[:PART], same),
                     (full, part, same + b'x'), (full, part, same.replace(b'"x"', b'"y"'))):
            with self.assertRaises(ValueError):
                self.replay(rows)

    def test_trace(self):
        command = r'''sh /root/nginx_static.sh; printf '\n%s=%s\n' G_0123456789 "$?"'''
        inputs = [dict(offset=0, data=command + '\n')]
        for arch in ('aarch64', 'riscv64', 'x86_64', 'loongarch64'):
            def trace(n, fd=7):
                nr = 40 if arch == 'x86_64' else 71
                return f'GLENDA:TRACE t=4 a={nr} b={fd:#x} c=0x9 d={n:#x}\n'.encode()

            raw = (trace(99, 1) + trace(SIZE) + trace(2**64 - 11) + trace(PART) +
                   b'nginx-static-responses-ok\nnginx-static-ok\nG_0123456789=0\n')
            self.assertEqual(static_evidence(arch, inputs, raw),
                             dict(sendfile_bytes=SIZE + PART, sendfile_calls=2, eagain=1))
            for bad in (raw.replace(trace(PART), trace(PART, 1)), raw + trace(1),
                        raw + trace(2**64 - 5), raw.replace(b'=0\n', b'=1\n'),
                        raw.replace(b'nginx-static-ok', b'')):
                with self.assertRaises(RuntimeError):
                    static_evidence(arch, inputs, bad)


if __name__ == '__main__':
    unittest.main()
