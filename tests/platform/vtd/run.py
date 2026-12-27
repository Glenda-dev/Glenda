#!/usr/bin/env python3
"""Build and replay a disposable TCG-only Q35 VT-d test."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
from inject import inject  # noqa: E402

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(ROOT / 'tests/boot'))
from qemu_platform import check, firmware, kernel_args, qemu_command  # noqa: E402

CASES = {'slot7': 7, 'slot13': 13, 'no-device': None, 'no-dmar': None, 'width48': None}
DISCOVERY = (r'VTD discovery sid=(\d+) base=0xfed90000 cap=(0x[0-9a-f]+) '
             r'ecap=(0x[0-9a-f]+) aw=39 mask=32 iova=(0x[0-9a-f]+)')


def digest(path):
    with path.open('rb') as f:
        return hashlib.file_digest(f, 'sha256').hexdigest()


def parse(case, text):
    lines = text.splitlines()
    check(lines.count('GLENDA:ROOT') == 1 and 'GLENDA:FAIL' not in text, 'boot failure')
    records = [line for line in lines if line.startswith('VTD ')]
    check(records and lines.index(records[0]) > lines.index('GLENDA:ROOT'), 'missing probe')
    slot = CASES[case]
    if slot is None:
        check(records == ['VTD unsupported'], 'unexpected IOMMU activation')
        return records
    m = re.fullmatch(DISCOVERY, records[0])
    check(m is not None, 'discovery record')
    sid, cap, ecap, iova = (int(x, 0) for x in m.groups())
    check(sid == slot * 8 and 0 < iova < 2**32 - 4096 and not iova % 4096, 'SID or IOVA')
    check(cap >> 16 & 63 == 38 and cap & 0x1f00 == 0x200 and cap >> 54 & 3 == 3
          and cap >> 40 & 255 == 0 and cap & 0x90 == 0 and ecap & 12 == 0
          and ecap >> 8 & 1023 == 15 and cap >> 24 & 1023 == 34, 'capability record')

    def fault(delta, read, reason):
        return f'VTD fault sid={sid} iova={iova + delta:#x} read={read} reason={reason} status=0x2'

    expected = [records[0], 'VTD enabled context=absent bme=0', fault(0, 0, 2)]
    for gen in (1, 2):
        expected += [fault(0, 0, 5), fault(4096, 0, 5), fault(4096, 1, 6), fault(0, 0, 2),
                     f'VTD round={gen} bytes=256 page={8 + gen} guard=clean detached=1']
    expected.append('VTD core sessions=4 sync=8 tickets=8 resolved=6')
    expected.append(f'VTD PASS sid={sid} rounds=2 faults=9 bme=0 te=1 kind5=0')
    check(records == expected, f'{case} fault sequence or final state')
    return records


def gate():
    values = {k: int(v.split()[0]) for line in Path('/proc/meminfo').read_text().splitlines()
              for k, v in [line.split(':', 1)]}
    return values['MemAvailable'] > 6 * 2**20 and (
        values['SwapFree'] > 12 * 2**20 or values['MemAvailable'] > 11 * 2**20)


def launch(case, disk, tmp, log):
    check(os.getenv('GLENDA_X86_ACCEL', 'tcg') == 'tcg', 'test requires TCG')
    cmd = firmware('x86_64', disk, tmp, 1) + kernel_args(verbose=True)
    if case != 'no-dmar':
        bits = 48 if case == 'width48' else 39
        cmd += ['-device', f'intel-iommu,aw-bits={bits},intremap=off,caching-mode=off,device-iotlb=off']
    if case != 'no-device':
        cmd += ['-device', f'edu,addr={CASES[case] or 7:02x}.0,dma_mask=4294967295']
    deadline = time.monotonic() + 600
    while not gate():
        check(time.monotonic() < deadline, 'not enough memory for isolated QEMU')
        time.sleep(5)
    with log.open('wb') as stream, log.with_suffix('.stderr').open('wb') as err:
        sp.run(cmd, stdout=stream, stderr=err, stdin=sp.DEVNULL, timeout=60, check=True)
    parse(case, log.read_text(errors='replace'))


def snapshot(src):
    roots = ['Cargo.toml', 'Cargo.lock', 'Glenda.toml', '.cargo/config.toml',
             'boot', 'config', 'drivers', 'kernel', 'runtime', 'tools',
             'libs', 'interfaces', 'services']
    extensions = {'.rs', '.toml', '.lock', '.ld', '.S', '.idl', '.sha256', '.h', '.hpp',
                  '.cpp', '.go', '.mod', '.sum', '.sh', '.py', '.in'}
    for part in roots:
        root = ROOT / part
        for path in root.rglob('*') if root.is_dir() else (root,):
            if not path.is_file() or path.suffix not in extensions:
                continue
            check(path.resolve().is_relative_to(ROOT) and path.resolve().relative_to(ROOT).parts[0] != 'target', 'external input')
            dest = src / path.relative_to(ROOT)
            dest.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(path, dest)
    inject(src)


def exercise(report, glenda):
    report.mkdir(parents=True)
    with tempfile.TemporaryDirectory(prefix='glenda-vtd-') as tmp:
        src = Path(tmp)
        snapshot(src)
        env = dict(os.environ, TMPDIR=tmp, CARGO_TARGET_DIR=str(src/'target/cargo'))
        if not glenda:
            sp.run(['cargo', 'build', '--offline', '--locked', '-p', 'glenda-build',
                    '--bin', 'glenda'], cwd=src, env=env, check=True)
            glenda = src / 'target/cargo/debug/glenda'
        image = src / 'target/probe'
        sp.run([glenda.resolve(), '--offline', '--config', 'x86_64-uefi-base',
                'image', '--dev-slice', '--release', '--image-dir', image],
               cwd=src, env=env, check=True)
        disk = image / 'glenda.img'
        inputs = {'qemu': sp.check_output(qemu_command('x86_64') + ['--version'],
                                          text=True).splitlines()[0],
                  'image': digest(disk), 'profile': 'q35-tcg-edu',
                  'sources': {name: digest(HERE/name) for name in ('dmar.rs', 'probe.rs', 'bridge.rs', 'inject.py')}}
        (report/'inputs.json').write_text(json.dumps(inputs, indent=2)+'\n')
        for case in CASES:
            launch(case, disk, src, report/(case+'.log'))


def replay(report):
    inputs = json.loads((report/'inputs.json').read_text())
    check(inputs['profile'] == 'q35-tcg-edu' and re.fullmatch('[0-9a-f]{64}', inputs['image'])
          and inputs['qemu'].startswith('QEMU emulator version ')
          and inputs['sources'] == {name: digest(HERE/name) for name in ('dmar.rs', 'probe.rs', 'bridge.rs', 'inject.py')},
          'input provenance')
    runs = {}
    for case in CASES:
        path = report/(case+'.log')
        text = path.read_text(errors='replace')
        runs[case] = {'sha256': digest(path), 'records': parse(case, text)}
    return {'inputs': inputs, 'runs': runs}


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--report', type=Path)
    mode.add_argument('--replay', type=Path)
    parser.add_argument('--glenda', type=Path)
    args = parser.parse_args()
    if args.report:
        exercise(args.report, args.glenda)
    result = json.dumps(replay(args.report or args.replay), indent=2)+'\n'
    if args.report:
        (args.report/'summary.json').write_text(result)
    sys.stdout.write(result)
