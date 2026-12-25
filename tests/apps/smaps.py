#!/usr/bin/env python3
"""Run an isolated dynamic memory or writeback probe on Glenda."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

from events import build
from run import Guest, command, digest, prepare_layer, require


def check(arch, image, output, cost, paired, shm=False, sync_range=False, mincore=False):
    name = "shm" if shm else "pagecost" if cost else "smaps"
    if sync_range:
        name = "sync_range"
    if mincore:
        name = "mincore"
    output.mkdir(mode=0o700, parents=True, exist_ok=False)
    with tempfile.TemporaryDirectory(dir='/tmp') as temp:
        disk = Path(temp)/'root.ext4'
        binary = build(arch, output, name)
        layer = prepare_layer(arch, disk, None, {'/' + name: binary})
        with Guest(arch, output / 'boot', disk, image=image) as g:
            boot = json.loads((output/'boot/launch.json').read_text())
            require(boot['layer'] == layer['initial_sha256'] and boot['image'] == digest(image/'glenda.img'), "identity")
            command(g, 'uname -m', arch)
            command(g, '/' + name, 'smaps dirty isolation passed' if name == 'smaps' else name + ' passed')
            if sync_range:
                section = bytes(g.serial).split(b'range begin', 1)[-1].split(b'range end', 1)[0]
                require(section.count(b'GLENDA:FLUSH status=0') == 3, 'sync_file_range checkpoints')
            if paired:
                command(g, '/pagecost tracked', 'pagecost passed')
            command(g, 'sync')
            g.expect('/ # ')
            g.send('exit 0')
            g.finish(90)
            require(b'GLENDA:FLUSH status=0' in g.serial and b'GLENDA:FAIL' not in g.serial
                    and b'GLENDA:DENIED' not in g.serial, 'shutdown')
        with (output/'fsck.log').open('wb') as log:
            subprocess.run(['e2fsck', '-fn', disk], stdout=log, stderr=subprocess.STDOUT, check=True)
        report = dict(arch=arch, image=boot['image'], probe=digest(binary), status='pass', fsck=0)
        if sync_range:
            content = subprocess.check_output(['debugfs', '-R', 'cat /range-test', disk], stderr=subprocess.PIPE)
            require(content == b'A' + bytes(4095) + b'B' + bytes(8190) + b'C', 'durable range contents')
            report['range_checkpoints'] = 3
        (output/'report.json').write_text(json.dumps(report, indent=2) + '\n')


if __name__ == '__main__':
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('arch', choices=('aarch64', 'riscv64', 'x86_64'))
    parser.add_argument('--image', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--mincore", action="store_true", help="check residency vectors, guards, holes and fork")
    mode.add_argument("--sync-range", action="store_true", help="test file range writeback")
    mode.add_argument("--shm", action="store_true", help="test SysV and anonymous shared memory")
    mode.add_argument("--cost", action="store_true")
    mode.add_argument("--paired", action="store_true", help="also measure first writes after MADV_FREE")
    args = parser.parse_args()
    check(args.arch, args.image, args.output, args.cost or args.paired, args.paired, args.shm, args.sync_range,
          args.mincore)
