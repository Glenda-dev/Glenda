#!/usr/bin/env python3
"""Ephemeral loopback-only SSH into a private Glenda Alpine volume."""
import argparse
from contextlib import redirect_stdout
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tests/alpine"))
sys.path.insert(0, str(ROOT / "tests"))
sys.path.insert(0, str(ROOT / "tools/alpine"))
from ssh_session import Client, Forward, interactive, offline_inputs, stop_on_disconnect, storage_fault
from console import Guest, TARGET, IMAGE, TRACE, check_fixture_fsck, digest, require
from media import PLATFORMS, devices, firmware
from network.disks import prepare_layer
from apps.run import command, apk_online, guest_repository, require_index, REPO


def exercise(client, arch, report):
    payload = os.urandom(1024)
    result = client.run('cat >/root/proof && uname -m', data=payload)
    require(result.returncode == 0 and result.stdout == arch.encode() + b'\n', 'SSH upload or uname')
    result = client.run('cat /root/proof && exit 37')
    require(result.returncode == 37 and result.stdout == payload, 'SSH contents or exit status')
    report.update(ssh_exit=[0, 37], bytes=len(payload), sha256=sha256(payload).hexdigest())
    with tempfile.TemporaryFile() as log:
        result = client.run('printf first; printf second >&2; exit 12', log=log)
        log.seek(0)
        require(result.returncode == 12 and log.read() == b'firstsecond', 'SSH log or exit status')
    report['log_exit'] = 12
    script = b'test -t 0 && test -t 1 && echo terminal-$((18+24)) || exit 1\nexit 23\n'
    result = client.run(['-tt'], data=script)
    require(result.returncode == 23 and b'terminal-42' in result.stdout, 'SSH PTY or shell exit')
    report['terminal_exit'] = 23


def session(arch, image, directory, report, shell, server, mirror, forward, remote=None, cmdline="glenda.log=audit init=/bin/sh", cpus=4):
    extras = {}
    if server == 'openssh':
        require(mirror is None, 'OpenSSH probe requires the public repository')
        config = directory / 'config'
        config.write_text("""Port 2222
AddressFamily inet
ListenAddress 10.0.2.15
HostKey /run/trial
PasswordAuthentication no
KbdInteractiveAuthentication no
PermitRootLogin prohibit-password
AuthenticationMethods publickey
DisableForwarding yes
PidFile /run/trial.pid
""")
        extras['/root/trial.conf'] = config
    elif mirror is not None:
        extras = offline_inputs(Path(mirror), arch)
    disk = directory / 'root.ext4'
    layer = prepare_layer(arch, disk, None, extras)
    report.update(source=layer['source'], bind='127.0.0.1', port=forward.port)

    def launch(arch, image, disk, directory):
        return forward.forward(firmware(arch, image / 'glenda.img', directory, cpus) + devices(arch, disk))

    with Guest(arch, directory / 'boot', disk, image=image, cmd_builder=launch, cmdline=cmdline) as g:
        launch_info = json.loads((g.directory / 'launch.json').read_text())
        require(layer['initial_sha256'] == launch_info['layer'], 'unexpected SSH disk')
        report.update(image=launch_info['image'], manifest=launch_info['manifest'])
        require('GLENDA:PROBE PASS net' in command(g, '/usr/local/bin/probe net'), 'network')
        package = 'openssh-server' if server == 'openssh' else 'dropbear'
        if mirror is None:
            command(g, f'echo {REPO} >/root/main.repo')
            if REPO != guest_repository("official"):
                report["repository"] = REPO
            require_index(apk_online(g, 'update', report), g.arch)
            command(g, 'apk verify /var/cache/apk/APKINDEX.*.tar.gz')
            operation = 'add ' + package + (' openssh-keygen' if server == 'openssh' else '')
            install = apk_online(g, operation, report)
        else:
            command(g, 'apk verify /root/offline/*.apk')
            install = command(g, 'apk --no-network add /root/offline/*.apk')
        version = re.search(r'Installing ' + package + r' \(([^)]+)\)', install)
        require(version and 'OK:' in install and 'ERROR' not in install, 'SSH package install')
        report.update(package=package, version=version[1], offline=mirror is not None)
        try:
            with forward.connect(g, server=server) as client:
                if remote is not None:
                    report['remote_exit'] = client.execute(remote)
                elif shell:
                    report['remote_exit'] = client.interactive()
                else:
                    exercise(client, arch, report)
        finally:
            report['enosys'] = sorted({int(e[2]) for e in TRACE.finditer(g.serial)
                                       if int(e[2]) < 1000 and int(e[5], 16) == 2**64 - 38})
            if b'chroot("/var/empty"): Function not implemented' in g.serial:
                report['blocker'] = 'chroot /var/empty ENOSYS'
            elif b'ssh_sandbox_child: prctl(PR_SET_SECCOMP): Invalid argument' in g.serial:
                report['blocker'] = 'prctl PR_SET_SECCOMP EINVAL'
        command(g, 'test ! -e /root/.ssh && rm -f /root/proof && sync')
        g.expect('/ # ')
        g.send('exit 0')
        g.finish(90)
    require(b'GLENDA:FLUSH status=0' in g.serial and b'GLENDA:FAIL' not in g.serial
            and not storage_fault(g.serial), 'shutdown')
    fsck = sp.run(['e2fsck', '-fn', disk], check=True, stdout=sp.PIPE, stderr=sp.STDOUT,
                  env=dict(os.environ, LC_ALL='C'))
    check_fixture_fsck(fsck.stdout, arch)
    report['fsck'] = 0


def check(arch, image, directory, shell=False, server='dropbear', mirror=None, remote=None, cmdline="glenda.log=audit init=/bin/sh", cpus=4):
    require(server in ('openssh', 'dropbear'), 'unsupported SSH server')
    require(remote is None or (not shell and remote.strip()), 'invalid SSH command')
    directory = Path(directory).resolve()
    directory.mkdir(mode=0o700, exist_ok=False, parents=True)
    report = dict(status='fail', arch=arch, server=server)
    try:
        with tempfile.TemporaryDirectory(dir=directory) as tmp, Forward() as forward:
            session(arch, Path(image).resolve(), Path(tmp), report, shell, server, mirror, forward, remote, cmdline, cpus)
        require(not Path(tmp).exists(), 'temporary disk cleanup')
        report.update(cleanup={'guest_key_removed': True, 'guest_authorization_removed': True,
                               'host_key_directory_removed': True, 'temporary_volume_removed': True})
        report['status'] = 'pass'
    finally:
        (directory / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
    return report


def main(argv=None):
    try:
        with stop_on_disconnect():
            return launch(argv)
    except KeyboardInterrupt:
        return 130


def launch(argv):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cpus", type=int, choices=(1, 2, 4, 8), default=4,
                        help="virtual CPUs for this launch (default 4)")
    parser.add_argument('arch', choices=PLATFORMS)
    parser.add_argument("--cmdline",default="glenda.log=audit init=/bin/sh")
    parser.add_argument('--image', type=Path, default=IMAGE)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--shell", action="store_true", help="open an interactive SSH terminal")
    mode.add_argument("--command", help="run one SSH command, passing through stdin, stdout, stderr and status")
    parser.add_argument("--server", choices=["dropbear", "openssh"], default="dropbear")
    parser.add_argument("--output", type=Path, help="new report directory")
    parser.add_argument("--mirror", type=Path, help="verified selfhost package mirror for offline Dropbear")
    args = parser.parse_args(argv)
    if args.command is not None and not args.command.strip():
        parser.error('empty SSH command')
    if args.server == 'openssh' and args.mirror:
        parser.error('the offline mirror supplies Dropbear only')
    output = args.output or TARGET / 'apps-work' / f'ssh-{args.arch}-{time.time_ns()}'
    if args.command is not None:
        # Suppress Python progress lines only. The ssh subprocess inherits
        # the original descriptors directly, including binary input/output.
        with open(os.devnull, 'w') as quiet, redirect_stdout(quiet):
            report = check(args.arch, args.image, output, server=args.server, mirror=args.mirror,
                           remote=args.command, cmdline=args.cmdline, cpus=args.cpus)
        return report['remote_exit']
    print(output, flush=True)
    report = check(args.arch, args.image, output, args.shell, args.server, args.mirror, cmdline=args.cmdline, cpus=args.cpus)
    print(json.dumps(report, indent=2))
    return report.get('remote_exit', 0)


if __name__ == '__main__':
    os.umask(0o077)
    sys.exit(main())
