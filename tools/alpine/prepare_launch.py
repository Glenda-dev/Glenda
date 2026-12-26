"""Prepare a verified, private disposable Alpine copy. Caller owns its lifetime."""
import argparse
import os
from pathlib import Path
import re
import secrets
import stat
import subprocess as sp
import sys
import tempfile


def require(ok, message):
    if not ok:
        raise RuntimeError(message)


def private_copy(layer):
    directory, disk = layer.parent.lstat(), layer.lstat()
    require(directory.st_uid == disk.st_uid == os.geteuid()
            and directory.st_mode == stat.S_IFDIR | 0o700
            and disk.st_mode == stat.S_IFREG | 0o600 and disk.st_nlink == 1,
            "expected a private 0600 disk copy inside a private 0700 directory")


def debug(layer, command, write=False):
    args = ["debugfs", *(["-w"] if write else []), "-R", command, layer.absolute()]
    return sp.run(args, cwd=layer.parent, check=True, capture_output=True).stdout


def replace(layer, name, data, mode, group, exists=True):
    # debugfs can report failure with exit status 0. Check bytes and metadata.
    if exists:
        debug(layer, "rm " + name, True)
    with tempfile.NamedTemporaryFile(dir=layer.parent) as source:
        source.write(data)
        source.flush()
        debug(layer, f"write {Path(source.name).name} {name}", True)
    for field, value in (("uid", 0), ("gid", group), ("mode", "0100" + mode)):
        debug(layer, f"set_inode_field {name} {field} {value}", True)
    info = debug(layer, "stat " + name)
    require(b"Type: regular" in info and re.search(rb"Mode:\s+0" + mode.encode() + rb"\s", info)
            and re.search(rb"User:\s+0\s+Group:\s+" + str(group).encode() + rb"\s", info)
            and debug(layer, "cat " + name) == data, "cannot prepare " + name)


def prepare(layer, debian=False):
    layer = Path(layer)
    private_copy(layer)
    selector = "/etc/glenda.boot"
    if not debian:
        replace(layer, selector, b"init\n", "644", 0, exists=bool(debug(layer, "stat " + selector)))
    # Only the PTY regression needs proof of the guest no-echo transition.
    if os.environ.get("GLENDA_SERIAL_TEST_TRACE") == "1":
        replace(layer, "/etc/glenda.trace", b"all\n", "600", 0,
                exists=bool(debug(layer, "stat /etc/glenda.trace")))
    password = secrets.token_hex(16).encode() + b"\n"
    hashed = sp.run(["openssl", "passwd", "-6", "-stdin"], input=password,
                    check=True, capture_output=True).stdout.strip()
    require(re.fullmatch(rb"\$6\$[./A-Za-z0-9]{1,16}\$[./A-Za-z0-9]{86}", hashed),
            "cannot generate login hash")
    shadow = debug(layer, "cat /etc/shadow")
    updated, count = re.subn(rb"(?m)^root:[^:\n]+:", b"root:" + hashed + b":", shadow)
    require(count == 1, "unexpected root account")
    replace(layer, "/etc/shadow", updated, "640", 42)
    sp.run(["e2fsck", "-fn", layer.absolute()], check=True, capture_output=True)
    path = layer.absolute().with_name("login.password")
    with os.fdopen(os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600), "wb") as file:
        file.write(password)
    print(f"Serial login: root\nSession password file: {path}\n"
          "Read it in a second terminal. At the shell run poweroff to shut down.",
          file=sys.stderr, flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("layer", type=Path)
    parser.add_argument("--debian", action="store_true")
    opts = parser.parse_args()
    try:
        prepare(opts.layer, opts.debian)
    except (OSError, RuntimeError, sp.SubprocessError) as error:
        parser.exit(1, f"Cannot prepare login: {error}\n")
