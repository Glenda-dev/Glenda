#!/usr/bin/env python3
"""Verify Debian ifup and bounded NETLINK_ROUTE acknowledgements in a private VM."""
import argparse
import json
import os
from pathlib import Path
import re
import shlex
import subprocess as sp
import sys
import tempfile

sys.dont_write_bytecode = True
from check import ARCH, launch, read, validate
from console import Guest, copy_layer, digest, require

# Same ifinfomsg as Debian iproute2. Check both inherited and fresh sockets
# after dropping privilege. The socket opener alone must never authorize it.
AUTH = """import socket,struct,os
s=socket.socket(16,3,0)
s.bind((0,0))
msg=struct.pack("<IHHII4I",32,16,5,234,0,0,1,1,1)
def check(s,rc):
 if s.sendto(msg,(0,0))!=32: raise RuntimeError()
 x=s.recv(256)
 if len(x)!=36 or x[20:]!=msg[:16] or struct.unpack_from("<i",x,16)[0]!=rc: raise RuntimeError()
check(s,0)
os.setuid(65534)
if os.geteuid()!=65534: raise RuntimeError()
check(s,-1)
check(socket.socket(16,3,0),-1)
print("PERM",7*9)
"""


def exercise(g):
    def run(cmd, expected=0):
        g.expect("# ", 180)
        rc, out = g.command(cmd, status=None, timeout=120)
        require(rc == expected, "unexpected exit for " + cmd.split()[0])
        return out

    def state():
        text = run("ip addr show lo")
        require(re.search(r"^1: lo: <LOOPBACK,UP,LOWER_UP>", text, re.M)
                and "inet 127.0.0.1/8 scope host lo" in text, "wrong loopback state")

    run("export PATH=/usr/sbin:/usr/bin:/sbin:/bin; mkdir -p /run/network")
    state()
    out = run("ifup -a -v")
    require("ip link set dev lo up" in out and "RTNETLINK answers" not in out, "ifup did not run")
    run("ifup -a")
    run("ip link set dev lo up")
    require("PERM 63" in run("python3 -c " + shlex.quote("exec(" + repr(AUTH) + ")")), "permission check")
    for op in ("link set dev lo down", "link set dev eth0 up", "addr add 127.0.0.1/8 dev lo"):
        require("RTNETLINK answers" in run("ip " + op, 2), "expected netlink rejection")
    require("Operation not permitted" in run("ip route add 192.0.2.0/24 dev lo", 2), "route write")
    state()
    g.expect("# ")
    g.send("exit 0")
    g.finish(120)
    require(b"GLENDA:FLUSH status=0" in g.serial and not any(
        b"GLENDA:" + tag in g.serial for tag in (b"BLOCK_ERROR", b"FAIL", b"FAULT", b"STOP_FAILED")),
        "shutdown failed")


def check(image, source):
    arch = read(source.parent/"system/manifest.json")["arch"]
    require(arch in ARCH, "unsupported Debian architecture")
    before = validate(arch, source, full=True)["initial_sha256"]
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        disk = root/"root.ext4"
        copy_layer(source, disk)
        with Guest(arch, root/"boot", disk, image=image, cmd_builder=launch,
                   cmdline="glenda.log=audit init=/bin/sh") as g:
            record = read(root/"boot/launch.json")
            require(record["image"] == digest(image/"glenda.img") and record["layer"] == before
                    and record["manifest"] == digest(image/"boot.index"), "media identity")
            exercise(g)
        sp.run(["e2fsck", "-fn", disk], check=True, capture_output=True)
    require(digest(source) == before, "source changed")
    return dict(arch=arch, image=record["image"], manifest=record["manifest"], source=before,
                probe=digest(Path(__file__)), ifup_exits=[0, 0], root_ack=0, uid=65534,
                inherited_ack=-1, fresh_ack=-1, rejected=["lo-down", "eth0-up", "addr-add", "route-add"],
                loopback="127.0.0.1/8", fsck=0, status="pass")


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", required=True, type=Path)
    parser.add_argument("--disk", required=True, type=Path)
    args = parser.parse_args()
    print(json.dumps(check(args.image.resolve(), args.disk.resolve()), indent=2))
