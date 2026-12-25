#!/usr/bin/env python3
"""Ephemeral loopback-only SSH into a private Glenda Alpine volume."""
import argparse
from contextlib import contextmanager, ExitStack
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import socket
import subprocess as sp
import sys
import tempfile
import time

sys.dont_write_bytecode = True
ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tests/alpine"))
sys.path.insert(0, str(ROOT / "tests"))
from console import Guest, TARGET, IMAGE, TRACE, digest, require
from media import devices, firmware
from network.disks import prepare_layer
from apps.run import command, apk_online, REPO


def interactive(g, client):
    require(sys.stdin.isatty() and sys.stdout.isatty(), "interactive SSH requires a terminal")
    with sp.Popen(client + ["-tt"]) as child:
        try:
            while child.poll() is None:
                require(g.receive(.1), "guest stopped during SSH")
        finally:
            if child.poll() is None:
                child.terminate()
    require(child.returncode != 255, "lost SSH session")


class Client:
    """Drain the serial channel while SSH independently transports bytes."""

    def __init__(self, guest, args):
        self.guest, self.args = guest, args

    def run(self, command, data=b'', timeout=90, log=None):
        args = self.args + ([command] if isinstance(command, str) else command)
        stdout = sp.PIPE if log is None else log
        stderr = sp.PIPE if log is None else sp.STDOUT
        with ExitStack() as stack:
            stdin = sp.PIPE
            if command == ["-tt"]:
                # Dropbear hangs up its PTY on an SSH channel EOF. Keep
                # stdin open until the shell has consumed the exit command.
                require(len(data) <= 512, "oversized PTY script")
                reader, writer = os.pipe()
                stdin = stack.enter_context(os.fdopen(reader, 'rb'))
                stream = stack.enter_context(os.fdopen(writer, 'wb'))
                stream.write(data)
                stream.flush()
                data = None
            child = stack.enter_context(sp.Popen(args, stdin=stdin, stdout=stdout, stderr=stderr))
            deadline = time.monotonic() + timeout
            try:
                while True:
                    try:
                        stdout, stderr = child.communicate(data, timeout=.1)
                        return sp.CompletedProcess(args, child.returncode, stdout, stderr)
                    except sp.TimeoutExpired:
                        data = None
                        require(self.guest.receive(.01) and time.monotonic() < deadline, 'SSH timeout')
            finally:
                if child.poll() is None:
                    child.kill()

    def interactive(self):
        interactive(self.guest, self.args)


class Forward:
    """Own one disposable client key and one QEMU user-mode port forward."""

    def __enter__(self):
        self.temp = tempfile.TemporaryDirectory()
        self.directory = Path(self.temp.name)
        with socket.socket() as reservation:
            reservation.bind(('127.0.0.1', 0))
            self.port = reservation.getsockname()[1]
        self.key = self.directory / 'client'
        sp.run(['ssh-keygen', '-q', '-t', 'ed25519', '-C', 'trial', '-N', '', '-f', self.key], check=True)
        return self

    def __exit__(self, *exc):
        self.temp.cleanup()
        require(not self.directory.exists(), 'client key cleanup')

    def forward(self, cmd):
        args = list(cmd)
        require(args.count('-netdev') == 1, 'expected one network')
        i = args.index('-netdev') + 1
        require(i < len(args) and args[i] == 'user,id=net0', 'unexpected network')
        args[i] += f',hostfwd=tcp:127.0.0.1:{self.port}-:2222'
        return args

    def client(self, guest, out):
        public = re.findall(r'^ssh-ed25519 [A-Za-z0-9+/=]+', out, re.M)
        require(len(public) == 1, 'host key unavailable')
        hosts = self.directory / 'known_hosts'
        hosts.write_text(f'[127.0.0.1]:{self.port} ' + public[0] + '\n')
        return Client(guest, ['ssh', '-F', '/dev/null', '-o', 'StrictHostKeyChecking=yes',
                              '-o', f'UserKnownHostsFile={hosts}', '-o', 'GlobalKnownHostsFile=/dev/null',
                              '-o', 'IdentitiesOnly=yes', '-o', 'IdentityAgent=none', '-o', 'BatchMode=yes',
                              '-o', 'PreferredAuthentications=publickey', '-o', 'UpdateHostKeys=no',
                              '-o', 'ConnectTimeout=15', '-i', self.key, '-p', str(self.port), 'root@127.0.0.1'])

    @contextmanager
    def connect(self, guest, prompted=False, server='dropbear'):
        """Assumes apk installed the SSH daemon. Never adopt an existing .ssh directory."""
        public = self.key.with_suffix('.pub').read_text().strip()
        require(re.fullmatch(r'ssh-ed25519 [A-Za-z0-9+/=]+ trial', public), 'bad client public key')
        if not prompted:
            guest.expect('/ # ', 120)
        guest.command('mkdir -m 700 /root/.ssh')

        def console(text):
            guest.expect('/ # ', 120)
            return guest.command(text)[1]

        name = '/run/trial' if server == 'openssh' else '/run/glenda-ssh-' + os.urandom(6).hex()
        try:
            console(f"echo '{public}' >/root/.ssh/authorized_keys")
            if server == 'openssh':
                console('mkdir -p /run/sshd')
                console("ssh-keygen -q -t ed25519 -f /run/trial -N ''")
                out = console('cat /run/trial.pub')
                console('/usr/sbin/sshd -t -f /root/trial.conf')
                daemon = '/usr/sbin/sshd -D -e -f /root/trial.conf'
            else:
                out = console(f'dropbearkey -t ed25519 -f {name}')
                daemon = f'/usr/sbin/dropbear -F -E -s -j -k -p 10.0.2.15:2222 -r {name}'
            client = self.client(guest, out)
            console(f'{daemon} >{name}.log 2>&1 & echo $! >{name}.proc')
            try:
                console(f'sleep 1 && kill -0 $(cat {name}.proc)')
                yield client
            finally:
                if server == 'openssh':
                    console(f'tail -40 {name}.log')
                console(f'kill $(cat {name}.proc) || ! kill -0 $(cat {name}.proc)')
        finally:
            console(f'rm -f {name} {name}.pub {name}.log {name}.proc /root/.ssh/authorized_keys && rmdir /root/.ssh')
            console(f'test ! -e {name} && test ! -e /root/.ssh')


def offline_inputs(mirror, arch):
    """Take only the signed SSH packages from the toolchain inventory."""
    manifest = json.loads((mirror / arch / 'manifest.json').read_text())
    require(manifest['arch'] == arch, 'wrong package architecture')
    files = {}
    for name in ('dropbear', 'dropbear-openrc', 'skalibs-libs', 'utmps-libs'):
        item = manifest['packages'][name]
        path = mirror / item['path']
        require(path.resolve().parent == (mirror / 'main' / arch).resolve()
                and path.name == f"{name}-{item['version']}.apk"
                and digest(path) == item['sha256'], 'wrong cached package')
        files['/root/offline/' + path.name] = path
    return files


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


def session(arch, image, directory, report, shell, server, mirror, forward):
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
        return forward.forward(firmware(arch, image / 'glenda.img', directory, 1) + devices(arch, disk))

    with Guest(arch, directory / 'boot', disk, image=image, cmd_builder=launch) as g:
        launch_info = json.loads((g.directory / 'launch.json').read_text())
        require(layer['initial_sha256'] == launch_info['layer'], 'unexpected SSH disk')
        report.update(image=launch_info['image'], manifest=launch_info['manifest'])
        require('GLENDA:PROBE PASS net' in command(g, '/usr/local/bin/probe net'), 'network')
        package = 'openssh-server' if server == 'openssh' else 'dropbear'
        if mirror is None:
            command(g, f'echo {REPO} >/root/main.repo')
            apk_online(g, 'update', report)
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
                exercise(client, arch, report)
                if shell:
                    client.interactive()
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
    require(b'GLENDA:FLUSH status=0' in g.serial and b'GLENDA:FAIL' not in g.serial, 'shutdown')
    sp.run(['e2fsck', '-fn', disk], check=True, stdout=sp.DEVNULL)
    report['fsck'] = 0


def check(arch, image, directory, shell=False, server='dropbear', mirror=None):
    require(server in ('openssh', 'dropbear'), 'unsupported SSH server')
    directory = Path(directory).resolve()
    directory.mkdir(mode=0o700, exist_ok=False, parents=True)
    report = dict(status='fail', arch=arch, server=server)
    try:
        with tempfile.TemporaryDirectory(dir=directory) as tmp, Forward() as forward:
            session(arch, Path(image).resolve(), Path(tmp), report, shell, server, mirror, forward)
        require(not Path(tmp).exists(), 'temporary disk cleanup')
        report.update(cleanup={'guest_key_removed': True, 'guest_authorization_removed': True,
                               'host_key_directory_removed': True, 'temporary_volume_removed': True})
        report['status'] = 'pass'
    finally:
        (directory / 'report.json').write_text(json.dumps(report, indent=2) + '\n')
    return report


if __name__ == '__main__':
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('arch', choices=['aarch64','riscv64','x86_64'])
    parser.add_argument('--image', type=Path, default=IMAGE)
    parser.add_argument("--shell", action="store_true", help="open SSH terminal after transfer checks")
    parser.add_argument("--server", choices=["dropbear", "openssh"], default="dropbear")
    parser.add_argument("--output", type=Path, help="new report directory")
    parser.add_argument("--mirror", type=Path, help="verified selfhost package mirror for offline Dropbear")
    args = parser.parse_args()
    output = args.output or TARGET / 'apps-work' / f'ssh-{args.arch}-{time.time_ns()}'
    print(output, flush=True)
    print(json.dumps(check(args.arch, args.image, output, args.shell, args.server, args.mirror), indent=2))
