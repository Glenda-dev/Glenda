#!/usr/bin/env python3
"""Run concurrent real HTTP clients and servers inside one Glenda guest."""
import argparse
import json
import os
from pathlib import Path
import subprocess as sp
import tempfile

from run import Guest, TRACE, command, install, prepare_layer, require, digest, ApplicationFailure
from web_summary import AIO_COMMAND, aio_evidence, static_evidence

HERE = Path(__file__).resolve().parent


def trial(args, disk, report):
    extras = {'/root/web.conf': HERE / 'nginx.conf', '/root/web.py': HERE / 'python_web.py',
              '/root/web.js': HERE / 'node_web.js', '/root/nginx.sh': HERE / 'nginx.sh'}
    if args.nginx_static:
        for ext in ('conf', 'sh', 'py'):
            name = 'nginx_static.' + ext
            extras['/root/' + name] = HERE / name
        report['nginx_static'] = {}
        if args.nginx_aio:
            config = (HERE / 'nginx_static.conf').read_text()
            require(config.count('sendfile on;') == 1, 'unexpected sendfile configuration')
            aio = disk.parent / 'nginx_aio.conf'
            aio.write_text(config.replace('sendfile on;', 'sendfile off;\n    aio on;'))
            extras['/root/nginx_aio.conf'] = aio
            report['nginx_aio'] = {}
    if args.trace:
        trace = disk.parent / 'trace'
        trace.write_text('all\n')
        extras['/etc/glenda.trace'] = trace
    layer = prepare_layer(args.arch, disk, None, extras)
    report.update(source=layer['source'], image=digest(args.image / 'glenda.img'))
    for phase in ('install', 'reboot'):
        out = args.output / phase
        with Guest(args.arch, out, disk, image=args.image) as g:
            launch = json.loads((out / 'launch.json').read_text())
            require(launch['image'] == report['image'] and launch['layer'] ==
                    (layer['initial_sha256'] if phase == 'install' else report['post_install']), "identity")
            command(g, "uname -m", args.arch)
            if phase == 'install':
                require("GLENDA:PROBE PASS net" in command(g, "/usr/local/bin/probe net"), "network")
                install(g, args.apps, report)
            status = report[phase + '_tests'] = {}
            for app in report["versions"]:
                try:
                    command(g, "apk info -e " + app)
                    if app == 'python3':
                        mode = 'create' if phase == 'install' else 'read'
                        command(g, f'python3 -Bu /root/web.py {mode}', 'python-http-sqlite-ok', timeout=100)
                    elif app == 'nodejs':
                        report['node_mode'] = 'jitless' if args.jitless else 'default'
                        exe = 'node --jitless' if args.jitless else 'node'
                        command(g, exe + ' /root/web.js', 'node-http-ok', timeout=100)
                    elif app == 'nginx':
                        command(g, 'sh /root/nginx.sh', 'nginx-http-ok')
                    status[app] = "pass"
                except ApplicationFailure as error:
                    status[app] = 'fail'
                    print(error, flush=True)
            if args.nginx_static and set(report['versions']) == {'python3', 'nginx'}:
                try:
                    command(g, 'sh /root/nginx_static.sh', 'nginx-static-ok', timeout=180)
                    status['nginx_static'] = 'pass'
                except ApplicationFailure as error:
                    status['nginx_static'] = 'fail'
                    print(error, flush=True)
                if args.nginx_aio:
                    try:
                        command(g, AIO_COMMAND, 'nginx-aio-ok', timeout=180)
                        status['nginx_aio'] = 'pass'
                    except ApplicationFailure as error:
                        status['nginx_aio'] = 'fail'
                        print(error, flush=True)
            command(g, "sync")
            g.expect("/ # ")
            g.send("exit 0")
            g.finish(90)
            require(b"GLENDA:FLUSH status=0" in g.serial and b"GLENDA:FAIL" not in g.serial
                    and b"GLENDA:DENIED" not in g.serial, "shutdown")
            report[phase + "_enosys"] = sorted({int(e[2]) for e in TRACE.finditer(g.serial)
                                                if int(e[2]) < 1000 and int(e[5], 16) == 2**64 - 38})
        with (out / "fsck.log").open("wb") as log:
            sp.run(["e2fsck", "-fn", disk], check=True, stdout=log, stderr=sp.STDOUT,
                   env=dict(os.environ, LC_ALL="C"))
        report[phase + '_fsck'] = 0
        report['post_' + phase] = digest(disk)
        if 'fail' in status.values() or report['install']:
            raise RuntimeError("application test failure")
        if args.nginx_static:
            inputs = json.loads((out / 'input.json').read_text())
            report['nginx_static'][phase] = static_evidence(args.arch, inputs, g.serial)
            if args.nginx_aio:
                report['nginx_aio'][phase] = aio_evidence(args.arch, inputs, g.serial)
    report['status'] = 'pass'


if __name__ == '__main__':
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('arch', choices=('aarch64', 'riscv64', 'x86_64', 'loongarch64'))
    parser.add_argument('--apps', nargs='+', choices=('nginx', 'python3', 'nodejs'), default=['python3', 'nginx'])
    parser.add_argument('--jitless', action='store_true')
    parser.add_argument('--trace', action='store_true')
    parser.add_argument('--image', type=Path, required=True)
    parser.add_argument('--output', type=Path, required=True)
    parser.add_argument('--nginx-static', action='store_true',
                        help='also verify nginx sendfile with paced Python clients (requires --trace)')
    parser.add_argument('--nginx-aio', action='store_true',
                        help='also require nginx file AIO on the same HTTP workload (requires --nginx-static)')
    args = parser.parse_args()
    if args.nginx_aio and not args.nginx_static:
        parser.error('--nginx-aio requires --nginx-static')
    if args.nginx_static and (not args.trace or sorted(args.apps) != ['nginx', 'python3'] or args.jitless):
        parser.error('--nginx-static requires --trace and exactly python3 and nginx')
    args.output.mkdir(parents=True, exist_ok=False)
    report = dict(arch=args.arch, versions={}, install={}, status='fail')
    try:
        with tempfile.TemporaryDirectory(dir='/tmp') as work:
            trial(args, Path(work)/'root.ext4', report)
    finally:
        (args.output / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
