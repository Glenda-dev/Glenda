"""Offline checks for the private PostgreSQL and auxiliary boot evidence."""
from hashlib import sha256
import json
from pathlib import Path
import tempfile
import unittest

from postgres_summary import observed_wakes, session


class Session(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.layer = "a" * 64
        self.log = (b'aarch64\nG_0123456789=0\nGLENDA:FLUSH status=0\r\n'
                    b'GLENDA:ENVIRONMENT_REAPED\r\n')
        (self.root / 'serial.log').write_bytes(self.log)
        command = r'''uname -m; printf '\n%s=%s\n' G_0123456789 "$?"''' + '\n'
        self.write('input', [dict(offset=0, data=command)])
        self.write('launch', dict(arch='aarch64', image='esp', layer='original'))
        self.result = dict(serial=sha256(self.log).hexdigest(), layer=self.layer, returncode=0)
        self.write('result', self.result)
        self.fsck = self.root / 'fsck.log'
        self.fsck.write_text('e2fsck 1.47.4\n' + ''.join(f'Pass {i}: test\n' for i in range(1, 6))
                             + 'alp-aarch64: 2/64 files (0.0% non-contiguous), 5/32 blocks\n')

    def write(self, name, data):
        (self.root / f'{name}.json').write_text(json.dumps(data))

    def replay(self):
        return session(self.root, 'aarch64', 'esp', self.fsck, self.layer)

    def test_checks_complete_log_and_output_volume(self):
        _, raw, before, hashes = self.replay()
        self.assertEqual((raw, before, hashes['layer']), (self.log, 'original', self.layer))
        for field, changed in [('serial', '0' * 64), ('layer', 'b' * 64), ('returncode', 1)]:
            with self.subTest(field=field), self.assertRaises(RuntimeError):
                self.write('result', {**self.result, field: changed})
                self.replay()
        self.write('result', self.result)
        (self.root / 'serial.log').write_bytes(self.log + b'anything else\n')
        with self.assertRaises(RuntimeError):
            self.replay()

    def test_fsck_truncation_wrong_machine_and_warning(self):
        log = self.fsck.read_text()
        for changed in (log.split('alp-')[0], log.replace('aarch64', 'riscv64'),
                        log.replace('Pass 4:', 'Pass 3:'), log + 'WARNING: errors remain\n'):
            with self.subTest(log=changed), self.assertRaises(RuntimeError):
                self.fsck.write_text(changed)
                self.replay()

    def test_wait_must_finish_after_a_cross_slot_wake(self):
        wait = b'GLENDA:TRACE t=4 a=1013 b=0x62 c=0x0 d=0x0\n'
        wake = b'GLENDA:TRACE t=9 a=98 b=0x8150 c=0x1 d=0x1\n'
        end = b'GLENDA:TRACE t=4 a=98 b=0x8150 c=0x0 d=0x0\n'
        self.assertEqual(observed_wakes(wait + wake + end, 'riscv64'), 1)
        for raw in [wait + wake, wake + wait + end, wait + wake.replace(b't=9', b't=4') + end,
                    wait + wake.replace(b'd=0x1', b'd=0x0') + end,
                    wait + wake + end.replace(b'8150', b'8120')]:
            with self.subTest(raw=raw):
                self.assertEqual(observed_wakes(raw, 'riscv64'), 0)


if __name__ == '__main__':
    unittest.main()
