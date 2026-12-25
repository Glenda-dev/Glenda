#!/usr/bin/env python3
"""Exercise the signed Alpine PostgreSQL server with Unix peer or loopback SCRAM authentication."""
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
    transport = 'tcp' if args.tcp else 'local'
    standalone = args.socket_only or args.signal_only
    report['transport'] = None if standalone else transport
    probe = build(args.arch, args.output, 'signalfd')
    report.update(probe_sha256=digest(probe), signal_only=args.signal_only)
    extras = {'/signalprobe': probe, '/usr/local/bin/pgtest': Path(__file__).with_suffix('.sh')}
    if not args.signal_only and not args.tcp:
        extras['/unixpath'] = build(args.arch, args.output, 'unixpath')
        report['unixpath_sha256'] = digest(extras['/unixpath'])
    if args.trace:
        trace = disk.parent / 'trace'
        trace.write_text('all\n')
        extras['/etc/glenda.trace'] = trace
    layer = prepare_layer(args.arch, disk, None, extras)
    report.update(source=layer['source'], image=digest(args.image / 'glenda.img'))
    phases = ('install', 'reboot')
    if standalone:
        phases = ('socket',) if args.socket_only else ('signal',)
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
                    if not args.signal_only and not args.tcp:
                        command(g, "/unixpath", "unixpath passed")
                if phase == 'install':
                    require("GLENDA:PROBE PASS net" in command(g, "/usr/local/bin/probe net"), "network")
                    install(g, PACKAGES, report)
                    require(set(report['versions']) == set(PACKAGES), 'install')
                    command(g, "id postgres")
                    command(g, "mkdir -p /var/lib/postgresql && chown postgres:postgres /var/lib/postgresql")
                elif phase == 'reboot':
                    require(checksum(g, '/var/lib/postgresql/test/global/pg_control') == report['control'],
                            'server control file changed before restart')
                if not standalone:
                    command(g, "apk info -e postgresql18-client")
                    script = f"su -s /bin/sh -c 'sh /usr/local/bin/pgtest {phase} {transport}' postgres"
                    lines = command(g, script, f"postgres-{phase}-ok", timeout=480).splitlines()
                    auth = 'scram' if args.tcp else 'peer'
                    require(f'postgres-{auth}-ok' in lines and 'postgres-tally-3' in lines,
                            'connection type or committed tally')
                    if phase == 'install':
                        require('postgres-concurrency-rollback-ok' in lines, 'lock observation and rollback')
                    report[phase + '_auth'] = auth
                    report[phase + '_tally'] = 3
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
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument('--socket-only', action='store_true', help='only test signalfd and Unix sockets')
    mode.add_argument('--tcp', action='store_true', help='use guest loopback with SCRAM instead of local peer authentication')
    mode.add_argument('--signal-only', action='store_true', help='only boot the dynamic signalfd probe')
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
