#!/usr/bin/env python3
"""Replay the local Valkey probes and export checked, non-secret evidence."""
import argparse
import csv
import json
import math
from pathlib import Path
import re
from statistics import median

from app_summary import repository_evidence
from run import TRACE, digest, require
from console import clean, command_interval
from valkey import PACKAGES


def verify(folder):
    path = folder / 'report.json'
    info = json.loads(path.read_text())
    require(info['status'] == 'pass' and set(info['versions']) == set(PACKAGES), 'incomplete installation')
    require(all(re.fullmatch(r'[.0-9a-z_-]+', version) for version in info['versions'].values()), 'version')
    for key in ('image', 'rdb', 'index'):
        require(re.fullmatch('[0-9a-f]{64}', info[key]), 'digest')
    rows = {}
    trace = []
    advice = {}
    for phase in ('install', 'reboot'):
        base = folder / phase
        launch = json.loads((base / 'launch.json').read_text())
        require(launch['arch'] == info['arch'] and launch['image'] == info['image'], 'boot')
        if phase == 'reboot':
            require(launch['layer'] == info['post_install'], 'wrong disk')
        require(info[phase + '_fsck'] == 0 and (base / 'fsck.log').stat().st_size, 'fsck')
        raw = (base / 'serial.log').read_bytes()
        inputs = json.loads((base / 'input.json').read_text())
        trace.append(any(int(m[2]) == (39 if info['arch'] == 'x86_64' else 172) for m in TRACE.finditer(raw)))
        if info['arch'] == 'aarch64':
            # The trace carries the first two arguments and return value only.
            cmd = 'sh /root/valkey.sh ' + phase + ';'
            indexes = [i for i, row in enumerate(inputs) if row['data'].startswith(cmd)]
            require(len(indexes) == 1 and indexes[0]+1 < len(inputs), 'Valkey command offsets')
            i = indexes[0]
            segment = raw[inputs[i]['offset']:inputs[i+1]['offset']]
            advice[phase] = sum(int(m[2]) == 233 and int(m[4], 16) == 4096 and int(m[5], 16) == 0
                                for m in TRACE.finditer(segment))
            require(advice[phase] > 0, 'ARM64 madvise')
        require(b'GLENDA:ENVIRONMENT_REAPED' in raw and b'GLENDA:FLUSH status=0' in raw, 'shutdown')
        require(info[phase + '_enosys'] == sorted({int(m[2]) for m in TRACE.finditer(raw)
                if int(m[2]) < 1000 and int(m[5], 16) == 2**64-38}), 'enosys')
        checksum, status = command_interval(inputs, raw, 'sha256sum /root/kv/dump.rdb')
        require(status[1] == '0' and info['rdb'] + '  /root/kv/dump.rdb' in checksum.splitlines(), 'RDB')
        text, status = command_interval(inputs, raw, 'sh /root/valkey.sh ' + phase)
        lines = text[:status.start()].splitlines()
        require(status[1] == '0' and 'tcp-pong' in lines and f'valkey-{phase}-ok' in lines
                and 'Valkey is now ready to exit' in text, 'Valkey session')
        if phase == 'install':
            require('transaction-concurrency-expiry-ok' in lines, 'transaction')
            origin = repository_evidence(info, base, inputs, raw)
            verified, rc = command_interval(inputs, raw, 'apk verify /var/cache/apk/APKINDEX.*.tar.gz')
            indexes = re.findall(r'^(/var/cache/apk/APKINDEX\.[a-f0-9]+\.tar\.gz): OK$', verified, re.M)
            require(rc[1] == '0' and len(indexes) == 1, 'signed APKINDEX')
            index, rc = command_interval(inputs, raw, 'sha256sum ' + indexes[0])
            require(rc[1] == '0' and info['index'] + '  ' + indexes[0] in index.splitlines(), 'index digest')
            serial = clean(raw).decode(errors='replace')
            for package, version in info['versions'].items():
                require(f'Installing {package} ({version})' in serial, 'installation version')
            for line in lines:
                if line.startswith(('"GET",', '"SET",')):
                    name, *values = next(csv.reader([line]))
                    numbers = list(map(float, values))
                    require(len(numbers) == 8 and name not in rows and
                            all(math.isfinite(n) and n > 0 for n in numbers), 'benchmark')
                    rows[name] = dict(rps=numbers[0], p50_ms=numbers[3], p95_ms=numbers[4])
            require(set(rows) == {'GET', 'SET'}, 'benchmark rows')
        else:
            require('DB loaded from disk' in text, 'RDB load')
    require(all(trace), 'expected full tracing')
    return {k: info[k] for k in ('arch', 'image', 'index', 'versions', 'rdb', 'status', 'install_fsck',
                                 'reboot_fsck', 'install_enosys', 'reboot_enosys')} | origin | dict(
        traced=True, arm64_madvise_4k_ok=advice, clients=4, requests_per_test=100, benchmark=rows, report_sha256=digest(path))


def probe(folder, arch, image, paired=False):
    info = json.loads((folder/'report.json').read_text())
    base = folder/'boot'
    launch = json.loads((base/'launch.json').read_text())
    require(launch['arch'] == info['arch'] == arch and launch['image'] == info['image'] == image,
            'probe architecture or image')
    require(info['status'] == 'pass' and info['fsck'] == 0 and (folder/'fsck.log').stat().st_size, 'probe fsck')
    name = 'pagecost' if paired else 'smaps'
    require(digest(folder/name) == info['probe'], 'probe digest')
    raw = (base/'serial.log').read_bytes()
    inputs = json.loads((base/'input.json').read_text())
    require(b'GLENDA:ENVIRONMENT_REAPED' in raw and b'GLENDA:FLUSH status=0' in raw, 'probe shutdown')
    result = dict(probe_sha256=info['probe'], fsck=0, report_sha256=digest(folder/'report.json'))
    if not paired:
        text, rc = command_interval(inputs, raw, '/smaps')
        require(rc[1] == '0' and 'smaps dirty isolation passed' in text.splitlines(), 'smaps')
        return result
    for mode, cmd in [('ordinary', '/pagecost'), ('tracked', '/pagecost tracked')]:
        text, rc = command_interval(inputs, raw, cmd)
        require(rc[1] == '0' and 'pagecost passed' in text.splitlines() and
                ('MADV_FREE enabled' in text.splitlines()) == (mode == 'tracked'), 'cost mode')
        rows = re.findall(r'^pagecost (\d+) (\d+) (\d+) (\d+)$', text, re.M)
        require(len(rows) == 9, 'pagecost samples')
        result[mode + '_median_ns'] = dict(zip(('map', 'first_write', 'rewrite', 'fork_write_wait'),
                                               (median(map(int, col)) for col in zip(*rows[1:]))))
    return result


def suite(folder):
    arches = ('aarch64', 'riscv64', 'x86_64')
    runs = [verify(folder / ('kv-' + arch)) for arch in arches]
    image = runs[0]['image']
    for arch, run in zip(arches, runs):
        require(run['arch'] == arch and run['image'] == image, 'mixed images or architectures')
        run['smaps'] = probe(folder / ('smaps-' + arch), arch, image)
    return dict(runs=runs, aarch64_pagecost=probe(folder/'cost', 'aarch64', image, paired=True))


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--suite', type=Path, help='require matching smaps, pagecost and application media')
    parser.add_argument('folders', nargs='*', type=Path)
    args = parser.parse_args()
    if args.suite:
        require(not args.folders, 'use one suite directory')
        print(json.dumps(suite(args.suite), indent=2))
    else:
        runs = [verify(path) for path in args.folders]
        require(len(runs) == 3 and {r['arch'] for r in runs} == {'aarch64', 'riscv64', 'x86_64'},
                'exactly one run per ISA required')
        print(json.dumps(runs, indent=2))
