#!/usr/bin/env python3
"""Check the raw PostgreSQL acceptance records locally. Export no serial data."""
import argparse
import json
from pathlib import Path
import re

from app_summary import repository_evidence
from run import TRACE, digest, require
from console import clean, command_interval


def load(path):
    return json.loads(path.read_text())


def session(base, arch, image, fsck, expected_post=None):
    launch = load(base / 'launch.json')
    result = load(base / 'result.json')
    raw = (base / 'serial.log').read_bytes()
    inputs = load(base / 'input.json')
    require(launch['arch'] == arch and launch['image'] == image, 'media')
    require(result['returncode'] == 0 and result['serial'] == digest(base / 'serial.log')
            and re.fullmatch('[0-9a-f]{64}', result['layer'])
            and (expected_post is None or expected_post == result['layer']), 'boot result')
    require(b'GLENDA:ENVIRONMENT_REAPED' in raw and b'GLENDA:FLUSH status=0' in raw
            and b'GLENDA:FAIL' not in raw and b'GLENDA:DENIED' not in raw, 'shutdown')
    lines = fsck.read_text().splitlines()
    require(len(lines) == 7 and lines[0].startswith('e2fsck ')
            and all(lines[n].startswith(f'Pass {n}: ') for n in range(1, 6))
            and re.fullmatch(rf'alp-{arch}: \d+/\d+ files \([0-9.]+% non-contiguous\), '
                             r'\d+/\d+ blocks', lines[-1]), 'incomplete fsck')

    def check(cmd, *markers):
        text, status = command_interval(inputs, raw, cmd)
        body = text[:status.start()]
        require(status[1] == '0' and all(m in body.splitlines() for m in markers), 'command or marker')
        return body

    check('uname -m', arch)
    return check, raw, launch['layer'], dict(serial=result['serial'], fsck_log=digest(fsck),
                                              layer=result['layer'])


def probe(folder, arch, image, name):
    info = load(folder / 'report.json')
    require(info['status'] == 'pass' and info['arch'] == arch and info['image'] == image
            and info['probe'] == digest(folder / name) and info['fsck'] == 0, 'probe')
    check, raw, _, hashes = session(folder / 'boot', arch, image, folder / 'fsck.log')
    markers = ('shared futex passed', 'cancelled futex passed') if name == 'shm' else ()
    check('/' + name, name + ' passed', *markers)
    result = dict(probe=info['probe'], fsck=0, report=digest(folder / 'report.json'), **hashes)
    if name == 'sync_range':
        before, start, remaining = raw.partition(b'range begin')
        section, stop, after = remaining.partition(b'range end')
        require(start and stop and before and after and
                section.count(b'GLENDA:FLUSH status=0') == info['range_checkpoints'] == 3,
                'writeback checkpoints')
        result['checkpoints'] = 3
    return result


def observed_wakes(raw, arch):
    # Count only a completed wait following a positive wake at the same
    # address in another slot. Not all runs contend on a userspace lock.
    nr = 202 if arch == 'x86_64' else 98
    waiting, waking, count = {}, {}, 0
    for event in TRACE.finditer(raw):
        slot, op = int(event[1]), int(event[2])
        addr, how, rc = (int(event[i], 16) for i in (3, 4, 5))
        if op == 1013 and addr == nr:
            waiting[slot] = event.start()
        elif op == nr and how == 1 and 0 < rc < 2**63:
            waking[addr] = (slot, event.start())
        elif op == nr and how == 0:
            start = waiting.pop(slot, None)
            wake = waking.get(addr)
            if rc == 0 and start is not None and wake and wake[0] != slot and start < wake[1]:
                count += 1
                del waking[addr]
    return count


def postgres(folder, arch, image, transport):
    path = folder / 'report.json'
    info = load(path)
    require(info['status'] == 'pass' and info['arch'] == arch and info['image'] == image
            and info['transport'] == transport and not info['install'], 'trial')
    version = info['versions']['postgresql18']
    require(re.fullmatch(r'18\.[0-9]+-r[0-9]+', version), 'version')
    require(re.fullmatch('[0-9a-f]{64}', info['index']), 'repository identity')
    auth = 'peer' if transport == 'local' else 'scram'
    pg = '/var/lib/postgresql/test/global/pg_control'
    calls = (157, 289, 29, 30, 277) if arch == 'x86_64' else (167, 74, 194, 196, 84)
    result = dict(report=digest(path), version=version, index=info['index'], auth=auth)
    for stage in ('install', 'reboot'):
        base = folder / stage
        check, raw, layer, hashes = session(base, arch, image, base / 'fsck.log', info['post_' + stage])
        require(info[stage + '_fsck'] == 0 and info[stage + '_auth'] == auth
                and info[stage + '_tally'] == 3, 'database state')
        if stage == 'install':
            result.update(repository_evidence(info, base, load(base / 'input.json'), raw))
            check('/signalprobe', 'signalfd passed')
            require(info['probe_sha256'] == digest(folder / 'signalfd'), 'signal probe')
            if transport == 'local':
                check('/unixpath', 'unixpath passed')
                require(info['unixpath_sha256'] == digest(folder / 'unixpath'), 'unix probe')
            verified = check('apk verify /var/cache/apk/APKINDEX.*.tar.gz')
            indexes = re.findall(r'^(/var/cache/apk/APKINDEX\.[a-f0-9]+\.tar\.gz): OK$', verified, re.M)
            require(len(indexes) == 1, 'APKINDEX signature')
            check('sha256sum ' + indexes[0], info['index'] + '  ' + indexes[0])
            require(f'Installing postgresql18 ({version})' in clean(raw).decode(errors='replace'),
                    'installation')
        else:
            require(layer == info['post_install'], 'wrong disk')
        check('sha256sum ' + pg, info['control'] + '  ' + pg)
        check('apk info -e postgresql18-client')
        cmd = f"su -s /bin/sh -c 'sh /usr/local/bin/pgtest {stage} {transport}' postgres"
        text = check(cmd, f'postgres-{auth}-ok', 'postgres-tally-3', f'postgres-{stage}-ok')
        require(re.search(r'^uid=[1-9][0-9]*\(postgres\)', text, re.M) and
                'database system is shut down' in text and 'database system is ready to accept connections' in text,
                'non-root PostgreSQL lifecycle')
        listener = ('listening on Unix socket "/var/lib/postgresql/.s.PGSQL.5432"' if transport == 'local'
                    else 'listening on IPv4 address "127.0.0.1", port 5432')
        require(listener in text and text.count('listening on ') == 1, 'listener')
        if stage == 'install':
            require('postgres-concurrency-rollback-ok' in text.splitlines(), 'concurrency')
        successes, missing = set(), set()
        for event in TRACE.finditer(raw):
            nr, rc = int(event[2]), int(event[5], 16)
            if rc == 2**64 - 38 and nr < 1000:
                missing.add(nr)
            if rc < 2**63 and (nr != calls[0] or int(event[3], 16) == 1):
                successes.add(nr)
        require(set(calls) <= successes and sorted(missing) == info[stage + '_enosys'], 'syscall evidence')
        inputs = load(base / 'input.json')
        i, = [i for i, row in enumerate(inputs) if row['data'].startswith(cmd + ';')]
        segment = raw[inputs[i]['offset']:inputs[i+1]['offset']]
        result[stage] = dict(fsck=0, tally=3, enosys=sorted(missing), **hashes,
                             observed_wake_pairs=observed_wakes(segment, arch))
    return result


def suite(folder, prefix, image):
    results = {}
    for arch in ('aarch64', 'riscv64', 'x86_64'):
        stem = prefix + arch + '-'
        results[arch] = {
            'shm': probe(folder / (stem + 'shm'), arch, image, 'shm'),
            'sync_range': probe(folder / (stem + 'sync'), arch, image, 'sync_range'),
        }
        for transport in ('local', 'tcp'):
            results[arch][transport] = postgres(folder / (stem + transport), arch, image, transport)
    hashes = {item['report'] for row in results.values() for item in row.values()}
    require(len(hashes) == 12, 'duplicate reports')
    serials = {e['serial'] for row in results.values() for e in
               (row['shm'], row['sync_range'], row['local']['install'], row['local']['reboot'],
                row['tcp']['install'], row['tcp']['reboot'])}
    require(len(serials) == 18, 'duplicate boot transcripts')
    return dict(image=image, results=results)


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('folder', type=Path)
    parser.add_argument('--prefix', default='')
    parser.add_argument('--image', type=Path, required=True)
    args = parser.parse_args()
    print(json.dumps(suite(args.folder, args.prefix, digest(args.image / 'glenda.img')), indent=2))
