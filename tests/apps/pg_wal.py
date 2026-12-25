#!/usr/bin/env python3
"""Run official pgbench, cut power at a client COMMIT acknowledgment, then replay WAL."""
import argparse
import gzip
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import signal
import subprocess as sp
import tempfile
import time

from run import Guest, command, digest, install, prepare_layer, require
from console import TARGET, clean
from recovery import inspect


def read(path):
    return json.loads(path.read_text())


def archive(disk, dest):
    with disk.open('rb') as src, gzip.open(dest, 'xb', compresslevel=1) as out:
        shutil.copyfileobj(src, out, length=1 << 20)
    with gzip.open(dest, 'rb') as data:
        require(hashlib.file_digest(data, 'sha256').hexdigest() == digest(disk), 'bad crash copy')
    dest.chmod(0o400)


def stop(g):
    command(g, 'sync')
    g.expect('/ # ')
    g.send('exit 0')
    g.finish(120)
    require(b'GLENDA:FLUSH status=0' in g.serial and b'GLENDA:FAIL' not in g.serial
            and b'GLENDA:DENIED' not in g.serial, 'shutdown')


def run_as(phase):
    return f"su -s /bin/sh -c 'sh /usr/local/bin/pg_wal {phase}' postgres"


def cut(g):
    g.expect('/ # ')
    g.send(run_as('exercise') + ' || echo PG_TRIAL_FAILED')
    end = time.monotonic() + 480
    while b'PG_COMMIT_OK' not in g.serial[-1024:]:
        require(b'\nPG_TRIAL_FAILED\r\n' not in g.serial[-1024:], 'workload failed')
        require(time.monotonic() < end and g.receive(1), 'no acknowledgment')
    g.proc.kill()
    require(g.proc.wait(timeout=10) == -signal.SIGKILL, 'power cut failed')
    text = clean(bytes(g.serial)).decode(errors='replace')
    require(re.search(r'^COMMIT\nPG_COMMIT_OK', text, re.M), 'client COMMIT missing')
    args = []
    for name, pattern in [('START', '[0-9A-F]+/[0-9A-F]+'), ('OPEN', '[0-9]+'), ('COMMITTED', '[0-9]+')]:
        values = re.findall(rf'^PG_{name}=({pattern})$', text, re.M)
        require(len(values) == 1, 'missing WAL evidence ' + name)
        args.append(values[0])
    require(int(args[1]) < int(args[2]), 'transaction order')
    return args


def fsck(disk, out):
    with (out / 'fsck.log').open('xb') as log:
        sp.run(['e2fsck', '-fn', disk], check=True, stdout=log, stderr=sp.STDOUT)


def trial(arch, image, out, disk, report):
    before = prepare_layer(arch, disk, None, {'/usr/local/bin/pg_wal': Path(__file__).with_suffix('.sh')})
    report.update(source=before['source'], initial=before['initial_sha256'], image=digest(image/'glenda.img'),
                  manifest=digest(image/'boot.index'), script=digest(Path(__file__).with_suffix('.sh')))
    report['before'] = inspect(disk)
    expected = report['initial']
    for phase in ('prepare', 'exercise', 'recover'):
        base = out / phase
        with Guest(arch, base, disk, image=image) as g:
            launch = read(base/'launch.json')
            require(launch['layer'] == expected and launch['arch'] == arch and launch['image'] == report['image']
                    and launch['manifest'] == report['manifest'], 'wrong image or layer')
            command(g, 'uname -m', arch)
            if phase == 'prepare':
                require('GLENDA:PROBE PASS net' in command(g, '/usr/local/bin/probe net'), 'network')
                install(g, ['postgresql18'], report)
                require('postgresql18' in report['versions'], 'missing server')
                command(g, 'apk info -e postgresql18-client')
                command(g, 'apk info -L postgresql18-client | grep -E "(^|/)pgbench$"')
                command(g, 'mkdir -p /var/lib/postgresql && chown postgres:postgres /var/lib/postgresql')
                command(g, run_as('prepare'), 'PG_DONE_prepare', timeout=720)
                stop(g)
            elif phase == 'exercise':
                report['wal'] = cut(g)
            else:
                command(g, run_as('recover ' + ' '.join(report['wal'])), 'PG_DONE_recover', timeout=360)
                stop(g)
        result = read(base/'result.json')
        expected = digest(disk)
        killed = phase == 'exercise'
        require(result['layer'] == expected and result['returncode'] == (-signal.SIGKILL if killed else 0),
                'wrong VM result')
        report[phase] = dict(layer=expected)
        if killed:
            archive(disk, out/'interrupted.ext4.gz')
            report['mounted'] = inspect(disk, mounted=True)
        else:
            fsck(disk, base)
            report[phase].update(fsck=0, volume=inspect(disk))
        (out/'report.json').write_text(json.dumps(report, indent=2)+'\n')
    require(digest(TARGET/'alpine'/arch/'system.ext4') == report['source'], 'changed pristine source')
    report['status'] = 'pass'


def main():
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('arch', choices=('aarch64','riscv64','x86_64'))
    parser.add_argument('--image', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    args.output.mkdir(mode=0o700, parents=True, exist_ok=False)
    report = dict(arch=args.arch, status='fail', versions={}, install={})
    try:
        with tempfile.TemporaryDirectory(dir='/tmp') as temp:
            trial(args.arch, args.image, args.output, Path(temp)/'root.ext4', report)
    finally:
        (args.output/'report.json').write_text(json.dumps(report, indent=2)+'\n')


if __name__ == '__main__':
    main()
