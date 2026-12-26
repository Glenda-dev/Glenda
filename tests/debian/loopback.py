#!/usr/bin/env python3
"""Verify Debian ifup and bounded NETLINK_ROUTE acknowledgements in a private VM."""
import argparse
import json
import os
from pathlib import Path
import shlex
import sys
import tempfile

sys.dont_write_bytecode = True
import check as c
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


def steps():
    state = r"1: lo: <LOOPBACK,UP,LOWER_UP>.*[\s\S]*inet 127\.0\.0\.1/8 scope host lo.*"
    yield "env", "export PATH=/usr/sbin:/usr/bin:/sbin:/bin; mkdir -p /run/network", None, 0
    yield "initial", "ip addr show lo", state, 0
    yield "ifup", "ifup -a -v", r"\A(?![\s\S]*RTNETLINK answers)[\s\S]*ip link set dev lo up[\s\S]*", 0
    yield "repeat", "ifup -a", None, 0
    yield "link", "ip link set dev lo up", None, 0
    yield "permissions", "python3 -c " + shlex.quote("exec(" + repr(AUTH) + ")"), "PERM 63", 0
    for name, op in (("lo-down", "link set dev lo down"), ("eth0-up", "link set dev eth0 up"),
                     ("addr-add", "addr add 127.0.0.1/8 dev lo")):
        yield name, "ip " + op, ".*RTNETLINK answers.*", 2
    yield "route-add", "ip route add 192.0.2.0/24 dev lo", ".*Operation not permitted.*", 2
    yield "final", "ip addr show lo", state, 0


def check(image, source, output=None, replay=False):
    arch = c.read(source.parent/"system/manifest.json")["arch"]
    require(arch in c.ARCH, "unsupported Debian architecture")
    before = c.validate(arch, source, full=True)["initial_sha256"]
    require(not replay or output is not None, "replay requires --output")
    commands = list(steps())
    with tempfile.TemporaryDirectory() as tmp:
        root = output or Path(tmp)
        disk = Path(tmp)/"root.ext4"
        if not replay:
            if output:
                output.mkdir(mode=0o700, parents=True, exist_ok=False)
            copy_layer(source, disk)
            with Guest(arch, root/"boot", disk, image=image, cmd_builder=c.launch,
                       cmdline=c.cmdline("A", False)) as g:
                c.boot_prompt(g, "# ", 240)
                for _, command, _, expected in commands:
                    g.command(c.wrapped(command), timeout=120, status=expected)
                g.send("exit 0")
                g.finish(120)
            c.check_fs(disk, root/"fsck.log")
        c.verify_fs((root/"fsck.log").read_bytes())
        report = dict(arch=arch, image=digest(image/"glenda.img"), manifest=digest(image/"boot.index"),
                      source=before, probe=digest(Path(__file__)), ifup_exits=[0, 0], root_ack=0, uid=65534,
                      inherited_ack=-1, fresh_ack=-1, rejected=["lo-down", "eth0-up", "addr-add", "route-add"],
                      loopback="127.0.0.1/8", fsck=0, status="pass")
        evidence = c.inspect(root/"boot", "A", commands, arch, before, report["image"], report["manifest"],
                             source.stat().st_size, False)
        require(all(value == "pass" for value in evidence["checks"].values()), "loopback checks failed")
        require(digest(source) == before, "source changed")
        if output:
            report["evidence"] = evidence
            if replay:
                require(report == c.read(output/"report.json"), "replay mismatch")
            else:
                require(digest(disk) == evidence["after"], "changed volume")
                c.record(output/"report.json", report)
        return report


if __name__ == "__main__":
    os.umask(0o077)
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", required=True, type=Path)
    parser.add_argument("--disk", required=True, type=Path)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--replay", action="store_true")
    args = parser.parse_args()
    print(json.dumps(check(args.image.resolve(), args.disk.resolve(), args.output, args.replay), indent=2))
