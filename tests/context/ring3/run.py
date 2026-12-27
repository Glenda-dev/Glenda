"""Build a disposable AMD64 ring-three test image and verify its serial logs."""
import argparse
from hashlib import file_digest
import json
import os
from pathlib import Path
import shutil
import subprocess as sp
import sys
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
sys.path.insert(0, str(ROOT / 'tests/boot'))
from media import check_rootless
from qemu_platform import check, firmware


def digest(path):
    with path.open('rb') as f:
        return file_digest(f, 'sha256').hexdigest()


def observe(log, cpus):
    check_rootless('x86_64', cpus, log, sparse=cpus == 4)
    lines = log.read_text(errors='replace').splitlines()
    marker = f'GLENDA:RING3 mask={(1 << cpus)-1} gs=ok fs=ok ymm=ok timer=ok cr3=ok remap=ok'
    check([s for s in lines if s.startswith('GLENDA:RING3')] ==
          ([marker] if cpus > 1 else []), 'per-CPU result')
    required = ['GLENDA:PREEMPT']
    if cpus > 1:
        required += ['GLENDA:SIPI_RETIRED', marker, f'GLENDA:QUIESCENT peers={cpus-1}', 'GLENDA:SMP']
    required += ['GLENDA:TIMER', 'GLENDA:ISOLATION', 'GLENDA:PASS']
    check([s for s in lines if s in required] == required, 'trap and boot order')
    return dict(cpus=cpus, serial=digest(log), mask=(1 << cpus)-1 if cpus > 1 else 0)


def replay(report):
    rows = []
    with tempfile.TemporaryDirectory() as work:
        fake = Path(work) / 'altered.log'
        for cpus in (1, 2, 4):
            log = report / f'cpu-{cpus}.log'
            result = observe(log, cpus)
            rejected = []
            original = log.read_text(errors='replace')

            def reject(label, old, new):
                check(old in original, 'observation absent ' + label)
                fake.write_text(original.replace(old, new, 1))
                try:
                    observe(fake, cpus)
                except RuntimeError:
                    rejected.append(label)
                else:
                    raise RuntimeError('accepted contradiction ' + label)

            reject('isolation', 'GLENDA:ISOLATION', '')
            reject('topology', f'cpus={cpus}', 'cpus=0')
            if cpus > 1:
                for field in ['gs', 'fs', 'ymm', 'timer', 'cr3', 'remap']:
                    reject(field, f'{field}=ok', f'{field}=bad')
                reject('missing-core', f'mask={(1<<cpus)-1} ', 'mask=1 ')
                reject('double-result', 'GLENDA:RING3', 'GLENDA:RING3\nGLENDA:RING3')
                reject('late-retirement', 'GLENDA:SIPI_RETIRED', '')
            else:
                reject('unexpected-worker', 'GLENDA:TIMER', 'GLENDA:RING3 mask=1\nGLENDA:TIMER')
            rows.append(dict(**result, rejected=rejected))
    return rows


def install(src):
    # Build only from the source snapshot. Never edit the working kernel or
    # copy generated boot media, user configuration, credentials or caches.
    files = sp.check_output(['git', 'ls-files', '-z', '--cached', '--others',
                             '--exclude-standard', '--', 'Cargo.*', 'Glenda.toml', '.cargo/config.toml',
                             'boot', 'config', 'drivers', 'kernel',
                             'runtime', 'tools', 'libs', 'interfaces', 'services'],
                            cwd=ROOT).decode().split('\0')
    for name in filter(None, files):
        path = ROOT / name
        if not path.is_file() or path.suffix not in {
                '.rs', '.toml', '.lock', '.ld', '.S', '.idl', '.sha256', '.h', '.hpp', '.cpp',
                '.go', '.mod', '.sum', '.sh', '.py', '.in'}:
            continue
        check(path.resolve().is_relative_to(ROOT), 'external source link')
        target = src / name
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(path, target, follow_symlinks=False)
    arch = src / 'kernel/arch/src'
    smp = arch / 'smp.rs'
    text = smp.read_text()
    hooks = [
        ('let temp = tables.private_root()?;', 'probe::ring_init(boot, tables)?;', True),
        ('log(format_args!("GLENDA:SIPI_RETIRED"));', 'probe::dispatch(count, layout);', False),
        ('ACK[index].store(QUIESCENT, Ordering::Release);', 'probe::worker(index, layout);', False),
    ]
    for anchor, call, before in hooks:
        check(text.count(anchor) == 1, 'changed startup hook ' + anchor)
        text = text.replace(anchor, call+'\n    '+anchor if before else anchor+'\n    '+call)
    smp.write_text(text+'\nmod probe;\n')
    dest = arch / 'smp'
    shutil.copyfile(HERE / 'probe.rs', dest / 'probe.rs')
    sp.run(['clang', '--target=x86_64-unknown-none', '-c', HERE / 'probe.S',
            '-o', dest / 'probe.o'], check=True)
    sp.run(['objcopy', '-O', 'binary', '-j', '.text', dest / 'probe.o', dest / 'probe.bin'],
           check=True)


def exercise(report, glenda):
    report.mkdir(parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory(prefix='glenda-ring3-') as temp:
        src = Path(temp)
        install(src)
        env = dict(os.environ, TMPDIR=temp, CARGO_TARGET_DIR=str(src/'target/cargo'))
        if not glenda:
            sp.run(['cargo', 'build', '--offline', '--locked', '-p', 'glenda-build',
                    '--bin', 'glenda'], cwd=src, env=env, check=True)
            glenda = src / 'target/cargo/debug/glenda'
        image = src / 'target/probe'
        sp.run([glenda.resolve(), '--offline', '--config', 'x86_64-uefi-base',
                'image', '--dev-slice', '--release', '--image-dir', image],
               cwd=src, env=env, check=True)
        disk, = image.rglob('glenda.img')
        for cpus in (1, 2, 4):
            cmd = firmware('x86_64', disk, src, cpus)
            if cpus == 4:
                cmd[cmd.index('-smp') + 1] = 'cpus=4,maxcpus=6,sockets=2,cores=3,threads=1'
            log = report / f'cpu-{cpus}.log'
            with log.open('wb') as out:
                sp.run(cmd, stdin=sp.DEVNULL, stdout=out, stderr=sp.STDOUT,
                       check=True, timeout=90, cwd=src)
            observe(log, cpus)
        (report/'image.sha256').write_text(digest(disk)+'\n')
    (report/'results.json').write_text(json.dumps(replay(report), indent=2)+'\n')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--report', type=Path)
    mode.add_argument('--replay', type=Path)
    parser.add_argument('--glenda', type=Path)
    args = parser.parse_args()
    if args.report:
        exercise(args.report, args.glenda)
    folder = args.report or args.replay
    rows = replay(folder)
    check(rows == json.loads((folder / 'results.json').read_text()), 'stale result')
    print('AMD64 ring 3 passed for 1/2/4 CPUs, rejected', sum(len(r['rejected']) for r in rows))
