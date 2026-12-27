"""Loopback-only SSH transport shared with the standalone Alpine trial."""
from contextlib import contextmanager, ExitStack
import errno
import hashlib
import json
import os
from pathlib import Path
import re
import select
import signal
import socket
import subprocess as sp
import sys
import tempfile
import termios
import time


class GuestCommandFailed(RuntimeError):
    """A tagged guest command completed with a nonzero exit code."""


class AuthorizationCleanupFailed(RuntimeError):
    """The guest refused the authorization cleanup operation."""


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def storage_fault(serial):
    # A diagnostic may straddle two reads. Wait for a complete flush status.
    return (b'GLENDA:BLOCK_ERROR' in serial or b'GLENDA:STOP_FAILED' in serial
            or bool(re.search(rb'GLENDA:FLUSH (?!status=0\r?\n)[^\n]*\n', serial)))


@contextmanager
def stop_on_disconnect():
    """Unwind the client's terminal, credentials and VM on an external stop."""
    with ExitStack() as stack:
        for sig in (signal.SIGHUP, signal.SIGTERM):
            previous = signal.signal(sig, signal.default_int_handler)
            stack.callback(signal.signal, sig, previous)
        yield


@contextmanager
def defer_stop():
    """Finish a bounded guest-side authorization update before handling an interrupt."""
    saved = signal.pthread_sigmask(signal.SIG_BLOCK, (signal.SIGINT, signal.SIGHUP, signal.SIGTERM))
    try:
        yield
    finally:
        signal.pthread_sigmask(signal.SIG_SETMASK, saved)


def foreground(g, args):
    """Keep stdin/out/err connected to SSH and drain guest diagnostics separately."""
    with sp.Popen(args) as child:
        try:
            while child.poll() is None:
                require(g.receive(.1), "guest stopped during SSH")
        finally:
            if child.poll() is None:
                child.terminate()
                try:
                    child.wait(timeout=2)
                except sp.TimeoutExpired:
                    child.kill()
    return child.returncode


def interactive(g, client):
    require(sys.stdin.isatty() and sys.stdout.isatty(), "interactive SSH requires a terminal")
    fd = sys.stdin.fileno()
    saved = termios.tcgetattr(fd)
    try:
        status = foreground(g, client + ["-tt"])
    finally:
        # A killed client cannot undo raw mode. A hung-up PTY may be gone.
        try:
            termios.tcsetattr(fd, termios.TCSANOW, saved)
        except termios.error as exc:
            if exc.args[0] not in (errno.EIO, errno.ENOTTY):
                raise
    require(status != 255, "lost SSH session")
    return status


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
        return interactive(self.guest, self.args)

    def execute(self, command):
        # Put options before the destination and stop option parsing explicitly.
        require(isinstance(command, str) and command, 'empty SSH command')
        return foreground(self.guest, self.args[:-1] + ['-T', '--', self.args[-1], command])


class Forward:
    """Own one disposable client key and one QEMU user-mode port forward."""

    def __enter__(self):
        self.temp = tempfile.TemporaryDirectory()
        try:
            self._generate()
        except BaseException:
            self.temp.cleanup()
            raise
        return self

    def _generate(self):
        self.directory = Path(self.temp.name)
        with socket.socket() as reservation:
            reservation.bind(('127.0.0.1', 0))
            self.port = reservation.getsockname()[1]
        self.key = self.directory / 'client'
        sp.run(['ssh-keygen', '-q', '-t', 'ed25519', '-C', 'trial', '-N', '', '-f', self.key], check=True)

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

        def console(text):
            guest.expect('/ # ', 120)
            return guest.command(text)[1]

        name = '/run/trial' if server == 'openssh' else '/run/glenda-ssh-' + os.urandom(6).hex()
        owned = installed = False
        try:
            with defer_stop():
                guest.command('mkdir -m 700 /root/.ssh')
                owned = True
            console(f"echo '{public}' >/root/.ssh/authorized_keys")
            installed = True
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
            if owned:
                with defer_stop():
                    try:
                        # A failed write may have left the newly created directory
                        # empty. After successful setup require our exact key.
                        remove = ('test -f authorized_keys && test "$(stat -c %h authorized_keys)" = 1 && '
                                  f"echo '{public}' | cmp -s - authorized_keys && rm authorized_keys")
                        if not installed:
                            remove = f"if test -e authorized_keys; then {remove}; fi"
                        try:
                            console("test ! -L /root/.ssh && (cd -P /root/.ssh && "
                                    f"test ! -L authorized_keys && {remove}) && rmdir /root/.ssh")
                        except GuestCommandFailed as error:
                            raise AuthorizationCleanupFailed('authorization cleanup failed') from error
                    finally:
                        console(f'rm -f {name} {name}.pub {name}.log {name}.proc')
                    console(f'test ! -e {name} && test ! -e /root/.ssh && test ! -L /root/.ssh')


PACKAGES = ('dropbear', 'dropbear-openrc', 'skalibs-libs', 'utmps-libs')


def packages(mirror, arch):
    """Take only the signed SSH packages from the toolchain inventory."""
    manifest = json.loads((mirror / arch / 'manifest.json').read_text())
    require(manifest['arch'] == arch, 'wrong package architecture')
    for name in PACKAGES:
        item = manifest['packages'][name]
        require(re.fullmatch(r'[A-Za-z0-9_.+-]+', item['version']), 'bad package version')
        relative = Path('main') / arch / f"{name}-{item['version']}.apk"
        path = mirror / relative
        require(item['path'] == relative.as_posix() and path.is_file()
                and path.resolve() == mirror.resolve() / relative, 'wrong cached package path')
        data = path.read_bytes()
        require(hashlib.sha256(data).hexdigest() == item['sha256'], 'wrong cached package')
        yield name, path, data, {k: item[k] for k in ('path', 'version', 'sha256')}


def offline_inputs(mirror, arch):
    return {'/root/offline/' + path.name: path for _, path, _, _ in packages(mirror, arch)}


def include_packages(mirror, output, arch):
    """Copy four inventory-checked APKs and only their inventory entries."""
    entries = {}
    for name, _, data, entry in packages(mirror, arch):
        dest = output / entry['path']
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes(data)
        entries[name] = entry
    manifest = output / arch / 'manifest.json'
    manifest.parent.mkdir()
    manifest.write_text(json.dumps(dict(arch=arch, packages=entries), sort_keys=True) + '\n')
    offline_inputs(output, arch)


def stage_packages(mirror, arch, layer):
    """Only call with an already verified private root copy."""
    def debug(command, write=False):
        args = ['debugfs', *(['-w'] if write else []), '-R', command, layer]
        return sp.run(args, cwd=layer.parent, stdout=sp.PIPE, stderr=sp.PIPE, check=True).stdout

    files = list(packages(mirror, arch))
    require(not debug('stat /root/offline'), 'offline staging directory exists')
    debug('mkdir /root/offline', True)
    require(b'Type: directory' in debug('stat /root/offline'), 'cannot create package directory')
    for n, (_, source, data, _) in enumerate(files):
        dest = '/root/offline/' + source.name
        # Only checked names and private short paths enter debugfs commands.
        tmp = layer.parent / f'package{n}'
        tmp.write_bytes(data)
        debug(f'write {tmp.name} {dest}', True)
        require(debug('cat ' + dest) == data, 'staged package mismatch')
        tmp.unlink()
    sp.run(['e2fsck', '-fn', layer], stdout=sp.DEVNULL, stderr=sp.PIPE, check=True)


class Bootstrap:
    """A bounded serial channel for the standalone trial. Never log SSH data."""

    def __init__(self, proc):
        self.proc = proc
        self.pending = bytearray()
        self.streaming = False
        self.storage_failed = False

    def receive(self, wait):
        if not select.select([self.proc.stdout], [], [], wait)[0]:
            return True
        data = os.read(self.proc.stdout.fileno(), 65536)
        if not data:
            return False
        self.pending.extend(data)
        require(b'GLENDA:FAIL' not in self.pending, 'guest failure')
        # Keep servicing the console so we can still retire our key and stop.
        # Never accept a later successful flush as recovery of a failed I/O.
        self.storage_failed |= storage_fault(self.pending)
        if self.streaming:
            # The prompt is consumed before SSH starts. Keep only enough
            # history to detect split failure markers during long commands.
            del self.pending[:-32]
        require(len(self.pending) < 8 << 20, 'bootstrap output limit')
        return True

    def expect(self, marker, timeout=120):
        end = time.monotonic() + timeout
        while marker.encode() not in self.pending:
            require(time.monotonic() < end and self.receive(.5), 'guest console timeout or EOF')
        output, _, self.pending = self.pending.partition(marker.encode())
        return output.decode(errors='replace').replace('\r', '')

    def command(self, command):
        tag = 'G_' + os.urandom(8).hex()
        text = command + "; printf '\\n%s=%s\\n' " + tag + ' "$?"\n'
        self.proc.stdin.write(text.encode())
        self.proc.stdin.flush()
        out = self.expect(tag + '=')
        if self.expect('\n') != '0':
            raise GuestCommandFailed('guest command failed: ' + command.split()[0])
        return 0, out

    def shutdown(self, *, check_authorization=True):
        self.expect('/ # ')
        self.command('test ! -e /root/.ssh && sync' if check_authorization else 'sync')
        self.expect('/ # ')
        self.proc.stdin.write(b'exit 0\n')
        self.proc.stdin.flush()
        self.expect('GLENDA:FLUSH status=0')
        self.expect('GLENDA:ENVIRONMENT_REAPED')
        deadline = time.monotonic() + 60
        while self.receive(.25):
            require(time.monotonic() < deadline, 'guest shutdown timeout')
        require(self.proc.wait(timeout=10) == 0, 'guest shutdown failed')
        require(not self.storage_failed, 'guest storage failure')


def foreground_session(guest, forward, command):
    """Consume the pending prompt and reserve the serial stream for cleanup."""
    with forward.connect(guest) as client:
        guest.expect('/ # ')
        guest.streaming = True
        try:
            return client.interactive() if command is None else client.execute(command)
        finally:
            guest.streaming = False
            guest.command('true')  # restore the console prompt for Forward.connect


def trial(arch, mirror, layer, args, command, *, on_boot=None):
    if command is None:
        require(sys.stdin.isatty() and sys.stdout.isatty(), 'interactive SSH needs a terminal')
    stage_packages(mirror, arch, layer)
    with Forward() as forward, sp.Popen(forward.forward(args), stdin=sp.PIPE, stdout=sp.PIPE,
                                        start_new_session=True) as proc:
        try:
            guest = Bootstrap(proc)
            boot = guest.expect('/ # ')
            if on_boot is not None:
                on_boot(boot)
            guest.command('apk verify /root/offline/*.apk')
            guest.expect('/ # ')
            _, install = guest.command('apk --no-network add /root/offline/*.apk')
            require('Installing dropbear (' in install and 'OK:' in install and 'ERROR' not in install,
                    'Dropbear installation failed')
            guest.expect('/ # ')
            guest.command('rm /root/offline/*.apk && rmdir /root/offline')
            status = foreground_session(guest, forward, command)
            guest.shutdown()
            return status
        finally:
            if proc.poll() is None:
                proc.kill()
