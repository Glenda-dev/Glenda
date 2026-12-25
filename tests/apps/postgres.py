#!/usr/bin/env python3
"""Exercise the signed Alpine PostgreSQL server using a local peer-authenticated socket."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import tempfile

from events import build
from run import Guest, TRACE, command, install, prepare_layer, require, digest, ApplicationFailure, checksum

PACKAGES = ['postgresql18']


def trial(args, disk, report):
    probe = build(args.arch, args.output, 'signalfd')
    report.update(probe_sha256=digest(probe), signal_only=args.signal_only)
    extras = {'/signalprobe': probe, '/usr/local/bin/pgtest': Path(__file__).with_suffix('.sh')}
    if args.trace:
        trace = disk.parent / 'trace'
        trace.write_text('all\n')
        extras['/etc/glenda.trace'] = trace
    layer = prepare_layer(args.arch, disk, None, extras)
    report.update(source=layer['source'], image=digest(args.image / 'glenda.img'))
    phases = ('signal',) if args.signal_only else ('install', 'reboot')
    for phase in phases:
        out = args.output / phase
        failure = None
        with Guest(args.arch, out, disk, image=args.image) as g:
            launch = json.loads((out / 'launch.json').read_text())
            require(launch['image'] == report['image'] and launch['layer'] ==
                    (layer['initial_sha256'] if phase != 'reboot' else report['post_install']), "identity")
            command(g, "uname -m", args.arch)
            try:
                if phase != 'reboot':
                    command(g, "/signalprobe", "signalfd passed")
                if phase == 'install':
                    require("GLENDA:PROBE PASS net" in command(g, "/usr/local/bin/probe net"), "network")
                    install(g, PACKAGES, report)
                    require(set(report['versions']) == set(PACKAGES), 'install')
                    command(g, "id postgres")
                    command(g, "mkdir -p /var/lib/postgresql && chown postgres:postgres /var/lib/postgresql")
                elif phase == 'reboot':
                    require(checksum(g, '/var/lib/postgresql/test/global/pg_control') == report['control'],
                            'server control file changed before restart')
                if not args.signal_only:
                    command(g, "apk info -e postgresql18-client")
                    command(g, "su -s /bin/sh -c 'sh /usr/local/bin/pgtest " + phase + "' postgres",
                            "postgres-" + phase + "-ok", timeout=360)
                if phase == 'install':
                    report['control'] = checksum(g, '/var/lib/postgresql/test/global/pg_control')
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
    parser.add_argument('--signal-only', action='store_true', help='only boot the dynamic signalfd probe')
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
