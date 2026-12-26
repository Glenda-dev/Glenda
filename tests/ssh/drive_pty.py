"""Drive real SSH clients through a PTY and check terminal restoration."""
import errno
import os
import pty
import select
import signal
import subprocess as sp
import termios
import time


def require(ok, why):
    if not ok:
        raise RuntimeError(why)


def interrupt(proc):
    # Allow the launcher to remove temporary authorization and flush first.
    proc.send_signal(signal.SIGINT)
    try:
        proc.wait(timeout=600)
    except sp.TimeoutExpired:
        proc.kill()
        raise


def interactive(args, arch, expected=None, *, stop=None, stopped_exit=130):
    """Drive the same interactive path a local terminal uses."""
    fd, slave = pty.openpty()
    try:
        original = termios.tcgetattr(slave)
        with sp.Popen(args, stdin=slave, stdout=slave, stderr=slave,
                      start_new_session=True, env=dict(os.environ, TERM="xterm")) as proc:
            received = bytearray()
            sent, deadline = False, time.monotonic() + 660
            terminated = False
            try:
                while time.monotonic() < deadline:
                    if not select.select([fd], [], [], 1)[0]:
                        if proc.poll() is not None:
                            break
                        continue
                    try:
                        part = os.read(fd, 4096)
                    except OSError as e:
                        if e.errno == errno.EIO:
                            break
                        raise
                    if not part:
                        break
                    received.extend(part)
                    require(len(received) <= 65536, "unexpected SSH terminal output")
                    if not sent and b"# " in received:
                        script = b"test -t 0 && test -t 1 && tty && uname -m && "
                        if expected is not None:
                            script += b"sha256sum /root/data && "
                            if stop is None:
                                script += b"echo snapshot > /root/data && "
                        script += b"echo TTY-$((20+22))\n"
                        if stop is None:
                            script += b"exit 23\n"
                        require(os.write(fd, script) == len(script), "short PTY write")
                        sent = True
                    if stop is not None and not terminated and b"TTY-42" in received:
                        require(not termios.tcgetattr(slave)[3] & termios.ECHO, "client did not enter raw mode")
                        proc.send_signal(stop)
                        terminated = True
                else:
                    raise TimeoutError("interactive SSH timeout")
            finally:
                if proc.poll() is None:
                    try:
                        proc.wait(5)
                    except sp.TimeoutExpired:
                        interrupt(proc)
            require(terminated == (stop is not None) and proc.returncode == (stopped_exit if stop else 23)
                    and sent and b"TTY-42" in received and b"/dev/pts/" in received
                    and (expected is None or expected.encode() in received)
                    and arch.encode() in received, "wrong terminal or content")
            require(termios.tcgetattr(slave) == original, "host terminal state changed")
    finally:
        os.close(fd)
        os.close(slave)
