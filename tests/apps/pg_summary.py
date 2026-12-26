#!/usr/bin/env python3
"""Replay a three-boot pgbench and crash-recovery trial without emitting raw logs."""
import argparse
import gzip
import hashlib
import json
import math
from pathlib import Path
import re

from app_summary import repository_evidence
from run import digest, require
from console import clean, command_interval
from pg_wal import read, run_as


def capture(text, pattern):
    matches = re.findall(pattern, text, re.M)
    require(len(matches) == 1, 'missing or ambiguous ' + pattern)
    return matches[0]


def workload(text):
    require('PG_BENCH_BEGIN' in text and 'PG_BENCH_END' in text, 'missing load')
    lines = text.split('PG_BENCH_BEGIN', 1)[1].split('PG_BENCH_END', 1)[0]
    require('pgbench: setting random seed to 9173' in lines.splitlines(), 'seed')
    for field, value in [('transaction type', '<builtin: TPC-B (sort of)>'),
                         ('scaling factor', '1'), ('query mode', 'prepared'),
                         ('number of clients', '2'), ('number of threads', '1'),
                         ('number of transactions per client', '25'),
                         ('number of transactions actually processed', '50/50')]:
        require(f'{field}: {value}' in lines.splitlines(), field)
    require(re.search(r'^number of failed transactions: 0\b', lines, re.M), 'transaction failure')
    tps = float(capture(lines, r'^tps = ([0-9.]+) \(without initial connection time\)$'))
    avg = float(capture(lines, r'^latency average = ([0-9.]+) ms$'))
    require(tps > 0 and avg > 0 and math.isclose(tps*avg, 2000, rel_tol=0.02), 'invalid timings')
    samples = [tuple(map(int, row)) for row in re.findall(r'^PG_SAMPLE (\d+) (\d+) (\d+)$', text, re.M)]
    require(len(samples) == 50 and {(c, i) for c, i, _ in samples} ==
            {(c, i) for c in (0, 1) for i in range(1, 26)}, 'pgbench log samples')
    times = sorted(us for _, _, us in samples)
    require(times[0] > 0, 'latency')
    flushes = lines.count('GLENDA:FLUSH status=0')
    require(flushes > 0 and 'GLENDA:FLUSH status=-' not in lines, 'no successful flush')
    return dict(transactions=50, failed=0, flushes=flushes, tps=tps, average_ms=avg, p50_ms=times[24]/1000,
                p95_ms=times[47]/1000, max_ms=times[-1]/1000)


def balance(text):
    row = capture(text, r'^PG_BALANCE=50\|(-?\d+)\|(-?\d+)\|(-?\d+)\|(-?\d+)$')
    require(len(set(row)) == 1, 'aggregate balances differ')
    return int(row[0])


def lsn(value):
    hi, lo = value.split('/')
    return int(hi, 16) << 32 | int(lo, 16)


def verify(folder, arch, image):
    path = folder/'report.json'
    info = read(path)
    require(info['status'] == 'pass' and info['arch'] == arch and not info['install'], 'failed trial')
    require(info['image'] == digest(image/'glenda.img') and info['manifest'] == digest(image/'boot.index'),
            'image identity')
    require(info['script'] == digest(Path(__file__).with_name('pg_wal.sh')), 'workload script')
    version = info['versions']['postgresql18']
    require(re.fullmatch(r'18\.\d+-r\d+', version) and re.fullmatch('[a-f0-9]{64}', info['index']), 'package')
    expected = info['initial']
    output = dict(version=version, index=info['index'], initial=expected, source=info['source'], report=digest(path))
    start, held, committed = info['wal']
    require(re.fullmatch('[0-9A-F]+/[0-9A-F]+', start) and 0 < int(held) < int(committed), 'identifiers')
    for phase in ('prepare', 'exercise', 'recover'):
        base = folder / phase
        launch, result = read(base/'launch.json'), read(base/'result.json')
        require(launch['image'] == info['image'] and launch['arch'] == arch
                and launch['manifest'] == info['manifest'] and launch['layer'] == expected, 'boot chain')
        expected = info[phase]['layer']
        require(result['layer'] == expected and result['serial'] == digest(base/'serial.log'), 'exit chain')
        raw = (base/'serial.log').read_bytes()
        inputs = read(base/'input.json')
        require(b'GLENDA:FAIL' not in raw and b'GLENDA:DENIED' not in raw and
                b'GLENDA:FLUSH status=-' not in raw, 'guest diagnostics')
        machine, rc = command_interval(inputs, raw, 'uname -m')
        require(rc[1] == '0' and arch in machine.splitlines(), 'guest machine')
        if phase == 'exercise':
            require(result['returncode'] == -9 and b'GLENDA:ENVIRONMENT_REAPED' not in raw, 'not a power cut')
            with gzip.open(folder/'interrupted.ext4.gz', 'rb') as stream:
                require(hashlib.file_digest(stream, 'sha256').hexdigest() == expected, 'crash image')
            require(inputs[-1]['data'].strip() == run_as('exercise') + ' || echo PG_TRIAL_FAILED', 'trial command')
            segment = raw[inputs[-1]['offset']:]
            text = clean(segment).decode(errors='replace')
            require('PG_TRIAL_FAILED' not in text.splitlines() and 'database system is shut down' not in text,
                    'workload terminated')
            require(f'PG_START={start}' in text.splitlines() and f'PG_OPEN={held}' in text.splitlines()
                    and f'PG_COMMITTED={committed}' in text.splitlines(), 'xids')
            require(re.search(r'^COMMIT\nPG_COMMIT_OK', text, re.M), 'no acknowledged commit')
            commit = text.split(f'PG_COMMITTED={committed}\n', 1)[1].split('\nCOMMIT\nPG_COMMIT_OK', 1)[0]
            require('GLENDA:COMMIT ' in commit and 'GLENDA:FLUSH status=0' in commit,
                    'commit lacks an observed filesystem flush')
            output['pgbench'] = workload(text)
            output['balance'] = balance(text)
            output['interrupted'] = expected
        else:
            require(result['returncode'] == 0 and b'GLENDA:ENVIRONMENT_REAPED' in raw and
                    b'GLENDA:FLUSH status=0' in raw, 'clean shutdown')
            require(info[phase]['fsck'] == 0 and 'Pass 5:' in (base/'fsck.log').read_text(), 'fsck')
            cmd = run_as('prepare' if phase == 'prepare' else 'recover ' + ' '.join(info['wal']))
            text, status = command_interval(inputs, raw, cmd)
            require(status[1] == '0' and 'PG_DONE_' + phase in text.splitlines(), 'server phase')
            output[phase] = dict(layer=expected, fsck=0)
            if phase == 'prepare':
                output.update(repository_evidence(info, base, inputs, raw))
                verified, rc = command_interval(inputs, raw, 'apk verify /var/cache/apk/APKINDEX.*.tar.gz')
                require(rc[1] == '0', 'signature')
                index = capture(verified, r'^(/var/cache/apk/APKINDEX\.[0-9a-f]+\.tar\.gz): OK$')
                hashed, rc = command_interval(inputs, raw, 'sha256sum ' + index)
                require(rc[1] == '0' and info['index'] + '  ' + index in hashed.splitlines(), 'index')
                require(f'Installing postgresql18 ({version})' in clean(raw).decode(errors='replace'), 'apk')
                require('usr/libexec/postgresql18/pgbench' in clean(raw).decode(errors='replace').splitlines(),
                        'original client package')
            else:
                require(re.search(r'^Database cluster state: +in production$', text, re.M), 'no crash state')
                require(re.search(rf'tx:\s*{held},.*desc: INSERT', text) and
                        re.search(rf'tx:\s*{committed},.*desc: COMMIT', text), 'WAL records')
                for marker in ('database system was interrupted', 'automatic recovery in progress',
                               'redo starts at', 'redo done at', 'aborted|committed', 'PG_RECOVERY_OK'):
                    require(marker in text, 'WAL replay ' + marker)
                require(output['balance'] == balance(text), 'recovered balance')
                pos = r'([0-9A-F]+/[0-9A-F]+)'
                redo_start = capture(text, r'redo starts at ' + pos)
                redo_end = capture(text, r'redo done at ' + pos)
                inserted = capture(text, rf'tx:\s*{held}, lsn: ' + pos)
                persisted = capture(text, rf'tx:\s*{committed}, lsn: ' + pos)
                require(lsn(redo_start) <= lsn(start) <= lsn(inserted) < lsn(persisted) <= lsn(redo_end),
                        'WAL records outside recovery interval')
                output['wal'] = dict(start=start, aborted=int(held), committed=int(committed),
                                     insert_lsn=inserted, commit_lsn=persisted, redo_start=redo_start, redo_end=redo_end)
        require(re.search(r'^uid=[1-9][0-9]*\(postgres\)', text, re.M), 'server identity')
        method = capture(text, r'^PG_SYNC fsync=on synchronous_commit=on full_page_writes=on wal_sync_method=([a-z_]+)$')
        require(output.setdefault('wal_sync_method', method) == method, 'sync mode changed')
    require(info['mounted']['needs_recovery'] and info['mounted']['start'] == 0
            and not info['recover']['volume']['needs_recovery']
            and info['prepare']['volume']['sequence'] != info['mounted']['sequence'], 'mounted metadata')
    return output


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('root', type=Path)
    parser.add_argument('--image', type=Path, required=True)
    args = parser.parse_args()
    rows = {arch: verify(args.root/arch, arch, args.image) for arch in ('aarch64','riscv64','x86_64')}
    require(len({item['interrupted'] for item in rows.values()}) == len(rows), 'duplicate disk')
    print(json.dumps(dict(image=digest(args.image/'glenda.img'), workload=digest(Path(__file__).with_name('pg_wal.sh')),
                          parameters=dict(scale=1, clients=2, threads=1, seed=9173, transactions_per_client=25,
                                          protocol='prepared', mode='TPC-B-like', fsync=True, synchronous_commit=True,
                                          full_page_writes=True),
                          results=rows), indent=2))
