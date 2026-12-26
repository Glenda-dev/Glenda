#!/usr/bin/env python3
"""Time repeated Alpine Valkey SET/GET pairs and replay both boots offline."""
import argparse
import csv
from hashlib import sha256
import json
import math
import os
from pathlib import Path
import re
from statistics import median
import tempfile
from unittest.mock import patch

import run
from app_summary import ARCHES, HASH, Replay, load, repository_fields, unique
from console import PLATFORMS, TRACE, check_fixture_fsck, command_interval, digest, require
from valkey import PACKAGES, trial

TSC_NOTICE = "monotonic: x86 linux, kernel clocksource is unknown, not using TSC"


def script():
    template = Path(__file__).with_name('valkey.sh').read_text()
    smoke = '    valkey-benchmark -h 127.0.0.1 -p 6379 -c 4 -n 100 -t set,get --csv'
    require(template.count(smoke) == 1, 'unexpected smoke benchmark')
    return template.replace(smoke, Path(__file__).with_suffix('.sh').read_text()).encode()


def counts(lines):
    result = {}
    for line in lines:
        name, sep, fields = line.partition(':')
        require(sep and name in ('cmdstat_set', 'cmdstat_get') and name not in result, 'commandstats')
        stats = unique([item.split('=', 1) for item in fields.split(',')])
        require(stats['failed_calls'] == stats['rejected_calls'] == '0'
                and stats['calls'].isdigit(), 'failed or rejected requests')
        result[name] = int(stats['calls'])
    require(len(result) == 2, 'missing commandstats')
    return result


def micros(lines):
    require(len(lines) == 2 and all(x.isdigit() for x in lines) and int(lines[1]) < 1000000, 'TIME')
    return int(lines[0]) * 1000000 + int(lines[1])


def benchmark(lines, arch=None):
    require(lines.count('kv-start') == lines.count('kv-end') == 1, 'benchmark boundaries')
    block = lines[lines.index('kv-start')+1:lines.index('kv-end')]
    previous = counts(block[:2])
    block = block[2:]
    samples, notices = [], 0
    for n in (100, 400, 400, 400):
        require(len(block) >= 10 and block[0] == f'kv-round {n}', 'round')
        # Valkey's x86 clock diagnostic goes to stderr without a newline.
        # It can immediately precede the first TIME reply printed by cat.
        if arch == 'x86_64' and block[1].startswith(TSC_NOTICE):
            block[1] = block[1].removeprefix(TSC_NOTICE)
            notices += 1
        elapsed = micros(block[6:8]) - micros(block[1:3])
        current = counts(block[8:10])
        require(all(current[k] - previous[k] == n for k in current), 'request count')
        previous = current
        header, *rows = csv.reader(block[3:6], strict=True)
        require(header == ['test', 'rps', 'avg_latency_ms', 'min_latency_ms', 'p50_latency_ms',
                           'p95_latency_ms', 'p99_latency_ms', 'p999_latency_ms', 'max_latency_ms'], 'CSV schema')
        sample = dict(requests_per_operation=n, pair_elapsed_us=elapsed)
        for name, row in zip(('SET', 'GET'), rows, strict=True):
            values = list(map(float, row[1:]))
            require(row[0] == name and len(values) == 8 and all(math.isfinite(x) and x >= 0 for x in values)
                    and values[0] > 0 and values[3] > 0 and sorted(values[2:]) == values[2:]
                    and values[2] <= values[1] <= values[-1], 'invalid benchmark values')
            sample[name] = dict(rps=values[0], p50_ms=values[3], p95_ms=values[4],
                                estimated_ms=round(1000 * n / values[0], 3))
        # Server TIME includes client process setup. Allow for millisecond timer rounding.
        require(elapsed > 0 and elapsed + 3000 >= sum(1e6*n/(sample[k]['rps']+.005)
                                                      for k in ('SET', 'GET')), 'inconsistent clocks')
        samples.append(sample)
        block = block[10:]
    require(not block, 'extra benchmark data')
    return dict(clients=4, clocksource_fallback_notices=notices, warmup=samples[0], samples=samples[1:],
                median_rps={k: median(s[k]['rps'] for s in samples[1:]) for k in ('SET', 'GET')})


class ValkeyReplay(Replay):
    def recorded(self, command):
        # Bind even failed attempts to the serial input, output and tagged exit.
        require(self.pos < len(self.rows), 'missing command')
        # The next command can be identical on retry. Only its offset bounds this attempt.
        interval = [self.inputs[self.pos], dict(data='', offset=self.inputs[self.pos+1]['offset'])]
        text, rc = command_interval(interval, self.raw, command)
        row = self.rows[self.pos]
        self.pos += 1
        require(type(row['exit']) is int and row == dict(command=command, exit=int(rc[1]),
                output=text[:rc.start(1)]) and text[rc.end():] == '\n/ # ', 'command record')
        if row['exit']:
            raise run.ApplicationFailure(command, row['exit'], row['output'])
        return text[:rc.start()]

    def command(self, guest, text, expected=None, timeout=90, status=0):
        if text.startswith(run.APK):
            # Let run.apk_online enforce its TLS retry policy, including an
            # installation completed in part before a connection dropped.
            out = self.recorded(text)
            require(not re.search(r'error:|fatal:|warning:|retrying|TLS:|permission denied', out, re.I),
                    'apk command error')
            return out
        return super().command(guest, text, expected, timeout, status)


def phase_evidence(folder, phase, report):
    base = folder / phase
    arch = report['arch']
    first = phase == 'install'
    launch = load(base / 'launch.json')
    result = load(base / 'result.json')
    raw = (base / 'serial.log').read_bytes()
    require(launch['arch'] == arch and launch['image'] == report['image']
            and launch['layer'] == report['initial' if first else 'post_install']
            and result['layer'] == report['post_' + phase] and result['returncode'] == 0
            and result['serial'] == sha256(raw).hexdigest(), 'boot identity')
    cmd = launch['command']
    require(cmd.count('-smp') == 1 and cmd[cmd.index('-smp')+1] == '1', 'expected one vCPU')
    require(report[phase + '_fsck'] == 0 and report[phase + '_enosys'] == []
            and not any(int(m[2]) < 1000 for m in TRACE.finditer(raw)), 'fsck or syscall trace')
    check_fixture_fsck((base / 'fsck.log').read_bytes(), arch)
    inputs = load(base / 'input.json')
    rows = [json.loads(line, object_pairs_hook=unique) for line in (base / 'commands.jsonl').read_bytes().splitlines()]
    replay = ValkeyReplay(arch, raw, inputs, rows)
    with patch.object(run, 'command', replay.command):
        run.command(replay, 'uname -m', arch)
        if first:
            run.command(replay, '/usr/local/bin/probe net', 'GLENDA:PROBE PASS net')
            seen = dict(versions={}, install={})
            run.install(replay, PACKAGES, seen)
            require(seen['versions'] == report['versions'] and seen['index'] == report['index']
                    and seen.get('retries', []) == report.get('retries', []), 'apk')
        else:
            require(run.checksum(replay, '/root/kv/dump.rdb') == report['rdb'], 'reboot RDB')
        for package in PACKAGES:
            run.command(replay, 'apk info -e ' + package)
        require(run.checksum(replay, '/root/valkey.sh') == sha256(script()).hexdigest(), 'guest script')
        # The unmodified server can emit startup warnings in its diagnostic log.
        command = 'sh /root/valkey.sh ' + phase
        text = replay.recorded(command)
        lines = text.splitlines()
        require(lines.count('tcp-pong') == 1 and lines.count(f'valkey-{phase}-ok') == 1
                and 'Valkey is now ready to exit' in text, 'Valkey session')
        if first:
            require(lines.count('transaction-concurrency-expiry-ok') == 1, 'transaction')
            require(run.checksum(replay, '/root/kv/dump.rdb') == report['rdb'], 'saved RDB')
        else:
            require('DB loaded from disk' in text and 'kv-start' not in lines, 'RDB load')
        run.command(replay, 'sync')
        require(replay.pos == len(rows), 'extra commands')
    return benchmark(lines, arch) if first else None


def verify(folder):
    report = load(folder / 'report.json')
    origin = repository_fields(report)
    require(report['status'] == 'pass' and report['arch'] in ARCHES
            and set(report['versions']) == set(PACKAGES), 'incomplete run')
    for key in ('image', 'index', 'initial', 'post_install', 'post_reboot', 'rdb'):
        require(re.fullmatch(HASH, report[key]), 'invalid digest')
    data = phase_evidence(folder, 'install', report)
    phase_evidence(folder, 'reboot', report)
    return {key: report[key] for key in ('arch', 'image', 'index', 'versions', 'rdb', 'status',
                                         'install_fsck', 'reboot_fsck')} | origin | dict(
        full_syscall_trace=False, retries=report.get('retries', []), report_sha256=digest(folder / 'report.json'), **data)


def summarize(image, runs):
    """Revalidate every pair of boots, reject reused boots and mixed media."""
    image = image.resolve(strict=True)
    disk, index = digest(image / 'glenda.img'), digest(image / 'boot.index')
    cpus = {'aarch64': 'cortex-a72', 'riscv64': 'rv64', 'x86_64': 'max'}
    serials, reports = set(), []
    for folder in runs:
        batch = {}
        for arch, cpu in cpus.items():
            base = folder / arch
            result = verify(base)
            require(result['arch'] == arch and result['image'] == disk, 'wrong arch or boot disk')
            if reports:
                require(reports[0][arch]['versions'] == result['versions'], 'mixed packages')
            for phase in ('install', 'reboot'):
                boot = load(base / phase / 'launch.json')
                cmd = boot['command']
                require(boot['uefi'] == PLATFORMS[arch][1] and boot['manifest'] == index
                        and cmd.count('-cpu') == cmd.count('-m') == 1 and cmd[cmd.index('-cpu')+1] == cpu
                        and cmd[cmd.index('-m')+1] == '2048' and '-enable-kvm' not in cmd
                        and cmd.count('-accel') <= 1 and ('-accel' not in cmd or cmd[cmd.index('-accel')+1] == 'tcg')
                        and (arch != 'x86_64' or '-accel' in cmd), 'unexpected firmware, CPU or backend')
                stamp = digest(base / phase / 'serial.log')
                require(stamp not in serials, 'duplicate boot')
                serials.add(stamp)
                result[phase + '_serial'] = stamp
            batch[arch] = result
        reports.append(batch)
    return dict(image=disk, manifest=index, cpus=cpus, vcpus=1, memory_mib=2048,
                boot_count=len(serials), runs=reports)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    modes = parser.add_subparsers(required=True, dest='mode')
    live = modes.add_parser('run')
    live.add_argument('arch', choices=ARCHES)
    live.add_argument('--image', type=Path, required=True)
    live.add_argument('--output', type=Path, required=True)
    live.set_defaults(trace=False)
    modes.add_parser('verify').add_argument('output', type=Path)
    combined = modes.add_parser('summary')
    combined.add_argument('--image', type=Path, required=True)
    combined.add_argument('runs', type=Path, nargs='+')
    args = parser.parse_args()
    if args.mode == 'summary':
        print(json.dumps(summarize(args.image, args.runs), indent=2))
        return
    if args.mode == 'run':
        os.umask(0o077)
        args.output.mkdir(parents=True, exist_ok=False)
        report = dict(arch=args.arch, versions={}, install={}, status='fail')
        try:
            with tempfile.TemporaryDirectory(dir='/tmp') as work:
                guest = Path(work) / 'valkey.sh'
                guest.write_bytes(script())
                trial(args, Path(work) / 'root.ext4', report, guest_script=guest, timeout=360)
        finally:
            (args.output / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
    print(json.dumps(verify(args.output), indent=2))


if __name__ == '__main__':
    main()
