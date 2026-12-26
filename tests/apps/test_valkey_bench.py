"""Synthetic Valkey serial evidence only. No network, fixture, or VM."""
import json
from pathlib import Path
import subprocess
import tempfile
import unittest

import valkey_bench as bench
from run import APK, DATA, PAYLOAD, REPO, guest_repository


def series():
    lines = ['kv-start']

    def stats(n):
        for key in ('get', 'set'):
            lines.append(f'cmdstat_{key}:calls={n},usec=13,usec_per_call=0.1,rejected_calls=0,failed_calls=0')

    total = 6
    stats(total)
    for count, rate in zip((100, 400, 400, 400), (50, 210, 270, 240)):
        lines.extend([f'kv-round {count}', '10', '100',
                      '"test","rps","avg_latency_ms","min_latency_ms","p50_latency_ms","p95_latency_ms",'
                      '"p99_latency_ms","p999_latency_ms","max_latency_ms"',
                      f'"SET","{rate}",10,1,10,15,17,20,23', '"GET",200,10,1,10,18,20,22,23', '15', '300'])
        total += count
        stats(total)
    return lines + ['kv-end']


def fixture(root, retry=None):
    arch = 'aarch64'
    index = '/var/cache/apk/APKINDEX.123abc.tar.gz'
    report = dict(arch=arch, status='pass', versions=dict.fromkeys(bench.PACKAGES, '9.2.2-r0'),
                  image='a'*64, initial='b'*64, post_install='c'*64, post_reboot='d'*64,
                  rdb='e'*64, index='f'*64)

    def command(cmd, output='', rc=0):
        tag = f'G_{len(rows):010x}'
        data = cmd + r"""; printf '\n%s=%s\n' """ + tag + ' "$?"\n'
        inputs.append(dict(data=data, offset=len(raw)))
        body = data + output + '\n\n' + tag + '='
        rows.append(dict(command=cmd, output=body, exit=rc))
        raw.extend((body + str(rc) + '\n/ # ').encode())

    for phase in ('install', 'reboot'):
        path = root / phase
        path.mkdir()
        first = phase == 'install'
        raw = bytearray(b'GLENDA:ENTRY\npid=1 kind=2 path=/lib/ld-musl-aarch64.so.1 detail=0\n/ # ')
        inputs, rows = [], []
        command('uname -m', arch)
        rdb = '/root/kv/dump.rdb'
        if first:
            command('/usr/local/bin/probe net', 'GLENDA:PROBE PASS net')
            command(f'echo {REPO} >/root/main.repo')
            if retry:
                command(APK + 'update', retry, rc=4)
                report['retries'] = [dict(command=APK + 'update', exit=4)]
            if REPO == guest_repository("official"):
                source = f'{REPO}/{arch}/APKINDEX.tar.gz'
            else:
                report['repository'] = REPO
                source = f'v3.25.1-124-gbda7dadb872 [{REPO}]'
            command(APK + 'update', source + '\nOK: 100 distinct packages available')
            command('apk verify /var/cache/apk/APKINDEX.*.tar.gz', index + ': OK')
            command('sha256sum ' + index, report['index'] + '  ' + index)
            for pkg in bench.PACKAGES:
                command('apk info -e ' + pkg, rc=1)
                command(APK + 'add ' + pkg, f'Installing {pkg} (9.2.2-r0)\nOK:')
            command("echo '" + PAYLOAD + "' >" + DATA)
        else:
            command('sha256sum ' + rdb, report['rdb'] + '  ' + rdb)
        for pkg in bench.PACKAGES:
            command('apk info -e ' + pkg, pkg)
        command('sha256sum /root/valkey.sh', bench.sha256(bench.script()).hexdigest() + '  /root/valkey.sh')
        body = ['transaction-concurrency-expiry-ok', *series()] if first else ['DB loaded from disk']
        command('sh /root/valkey.sh ' + phase, '\n'.join(
            ['tcp-pong', *body, 'Valkey is now ready to exit', f'valkey-{phase}-ok']))
        if first:
            command('sha256sum ' + rdb, report['rdb'] + '  ' + rdb)
        command('sync')
        inputs.append(dict(data='exit 0\n', offset=len(raw)))
        raw.extend(b'exit 0\nGLENDA:FLUSH status=0\nGLENDA:ENVIRONMENT_REAPED\n')
        (path / 'serial.log').write_bytes(raw)
        (path / 'input.json').write_text(json.dumps(inputs))
        (path / 'commands.jsonl').write_text(''.join(json.dumps(row)+'\n' for row in rows))
        (path / 'launch.json').write_text(json.dumps(dict(arch=arch, command=['-smp', '1'], image=report['image'],
            layer=report['initial' if first else 'post_install'])))
        (path / 'result.json').write_text(json.dumps(dict(returncode=0, layer=report['post_' + phase],
                                                          serial=bench.sha256(raw).hexdigest())))
        (path / 'fsck.log').write_text('e2fsck 1\n' + ''.join(f'Pass {n}: check\n' for n in range(1, 6)) +
                                      'alp-aarch64: 1/2 files (0.0% non-contiguous), 3/4 blocks\n')
        report[phase + '_fsck'] = 0
        report[phase + '_enosys'] = []
    (root / 'report.json').write_text(json.dumps(report))


class ValkeyBenchTests(unittest.TestCase):
    def test_amd64_clock_notice(self):
        data = series()
        data[4] = bench.TSC_NOTICE + data[4]
        self.assertEqual(bench.benchmark(data, 'x86_64')['clocksource_fallback_notices'], 1)
        with self.assertRaises(RuntimeError):
            bench.benchmark(data, 'aarch64')
        data[4] = bench.TSC_NOTICE + 'bad10'
        with self.assertRaises(RuntimeError):
            bench.benchmark(data, 'x86_64')

    def test_shell(self):
        subprocess.run(['sh', '-n'], input=bench.script(), check=True)

    def test_bad_samples(self):
        data = '\n'.join(series())
        for old, new in [('calls=106', 'calls=105'), ('failed_calls=0', 'failed_calls=1'),
                         ('"GET",200', '"GET",nan'), ('"GET"', '"SET"'), ('kv-end', 'kv-end\nkv-end'),
                         ('\n15\n', '\n11\n'), ('kv-round 400', 'kv-round 300')]:
            with self.subTest(old=old), self.assertRaises(RuntimeError):
                bench.benchmark(data.replace(old, new, 1).splitlines())

    def test_retries(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            fixture(root, 'TLS: unspecified error')
            self.assertEqual(bench.verify(root)['retries'], [dict(command=APK + 'update', exit=4)])
            path = root / 'report.json'
            path.write_text(json.dumps(dict(bench.load(path), retries=[])))
            with self.assertRaises(RuntimeError):
                bench.verify(root)
        with tempfile.TemporaryDirectory() as tmp:
            fixture(Path(tmp), 'TLS: unspecified error certificate')
            with self.assertRaises(RuntimeError):
                bench.verify(Path(tmp))

    def test_repository(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            fixture(root)
            path = root / 'report.json'
            report = bench.load(path)
            self.assertEqual(bench.verify(root).get('repository'), report.get('repository'))
            report['repository'] = 'https://example.invalid/main'
            path.write_text(json.dumps(report))
            with self.assertRaisesRegex(RuntimeError, 'repository'):
                bench.verify(root)

    def test_replay(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            fixture(root)
            result = bench.verify(root)
            self.assertEqual(result['median_rps'], dict(SET=240, GET=200))
            self.assertEqual(result['samples'][0]['pair_elapsed_us'], 5000200)
            for name, old, new in [('launch.json', 'c'*64, 'a'*64), ('input.json', 'sync', 'true'),
                                   ('fsck.log', 'Pass 5', 'Pass 4'), ('serial.log', 'status=0', 'status=1')]:
                path = root / 'reboot' / name
                before = path.read_text()
                path.write_text(before.replace(old, new))
                if name == 'serial.log':
                    result_path = path.with_name('result.json')
                    result_path.write_text(json.dumps(dict(bench.load(result_path), serial=bench.digest(path))))
                with self.subTest(name=name), self.assertRaises(RuntimeError):
                    bench.verify(root)
                path.write_text(before)


if __name__ == '__main__':
    unittest.main()
