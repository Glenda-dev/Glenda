#!/usr/bin/env python3
"""Replay the local Valkey probes and export checked, non-secret evidence."""
import csv
import json
import math
from pathlib import Path
import re
import sys

from run import TRACE, digest, require
from console import command_interval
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
                                 'reboot_fsck', 'install_enosys', 'reboot_enosys')} | dict(
        traced=True, clients=4, requests_per_test=100, benchmark=rows, report_sha256=digest(path))


if __name__ == '__main__':
    runs = [verify(Path(name)) for name in sys.argv[1:]]
    require(len(runs) == 3 and {r['arch'] for r in runs} == {'aarch64', 'riscv64', 'x86_64'},
            'exactly one run per ISA required')
    print(json.dumps(runs, indent=2))
