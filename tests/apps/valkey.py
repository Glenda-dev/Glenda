#!/usr/bin/env python3
"""Exercise the signed Alpine Valkey packages over guest loopback."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

from run import Guest, TRACE, command, install, prepare_layer, require, digest, ApplicationFailure, checksum

PACKAGES = ['valkey', 'valkey-cli', 'valkey-benchmark']


def trial(args, disk, report, *, guest_script=None, timeout=150):
    expected = disk.parent / "expected"
    expected.write_text("".join(f"{i}\n" for i in range(1, 33)))
    extras = {'/root/valkey.sh': guest_script or Path(__file__).with_suffix('.sh'), '/root/expected': expected}
    if args.trace:
        trace = disk.parent / 'trace'
        trace.write_text('all\n')
        extras['/etc/glenda.trace'] = trace
    layer = prepare_layer(args.arch, disk, None, extras)
    report.update(source=layer['source'], image=digest(args.image / 'glenda.img'))
    if guest_script:
        report['initial'] = layer['initial_sha256']
    for phase in ('install', 'reboot'):
        out = args.output / phase
        failure = None
        with Guest(args.arch, out, disk, image=args.image) as g:
            launch = json.loads((out / 'launch.json').read_text())
            require(launch['image'] == report['image'] and launch['layer'] ==
                    (layer['initial_sha256'] if phase == 'install' else report['post_install']), "identity")
            command(g, "uname -m", args.arch)
            try:
                if phase == 'install':
                    require("GLENDA:PROBE PASS net" in command(g, "/usr/local/bin/probe net"), "network")
                    install(g, PACKAGES, report)
                    require(set(report['versions']) == set(PACKAGES), 'install')
                else:
                    require(checksum(g, '/root/kv/dump.rdb') == report['rdb'], 'RDB identity')
                for package in PACKAGES:
                    command(g, "apk info -e " + package)
                if guest_script:
                    require(checksum(g, '/root/valkey.sh') == digest(guest_script), 'script identity')
                command(g, "sh /root/valkey.sh " + phase, "valkey-" + phase + "-ok", timeout=timeout)
                if phase == 'install':
                    report['rdb'] = checksum(g, '/root/kv/dump.rdb')
            except (ApplicationFailure, RuntimeError) as exc:
                failure = exc
            command(g, "sync")
            g.expect("/ # ")
            g.send("exit 0")
            g.finish(90)
            require(b"GLENDA:FLUSH status=0" in g.serial and b"GLENDA:FAIL" not in g.serial
                    and b"GLENDA:DENIED" not in g.serial, "shutdown")
            report[phase + "_enosys"] = sorted({int(e[2]) for e in TRACE.finditer(g.serial)
                                                if int(e[2]) < 1000 and int(e[5], 16) == 2**64 - 38})
        with (out / "fsck.log").open("wb") as log:
            subprocess.run(["e2fsck", "-fn", disk], check=True, stdout=log, stderr=subprocess.STDOUT)
        report[phase + '_fsck'] = 0
        report['post_' + phase] = digest(disk)
        if failure:
            raise failure
    report['status'] = 'pass'


if __name__ == '__main__':
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('arch', choices=('aarch64', 'riscv64', 'x86_64'))
    parser.add_argument('--trace', action='store_true')
    parser.add_argument('--image', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    args = parser.parse_args()
    args.output.mkdir(parents=True, exist_ok=False)
    report = dict(arch=args.arch, versions={}, install={}, status='fail')
    try:
        with tempfile.TemporaryDirectory(dir='/tmp') as work:
            trial(args, Path(work)/'root.ext4', report)
    finally:
        (args.output / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
