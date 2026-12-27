#!/usr/bin/env python3
"""Debian fault trials on one private copy at a time. Never publish a failed disk."""
import argparse
from functools import partial
import hashlib
import os
from pathlib import Path
import re
import secrets
import signal
import struct
import subprocess as sp
import sys
import tempfile
import zlib

HERE = Path(__file__).resolve().parent
ROOT = next(p for p in HERE.parents if (p/"tests/debian/check.py").is_file())
sys.path.insert(0, str(ROOT/"tests/debian"))
import check as c
import media
import recovery
from console import require
from prepare_launch import private_copy

CASES = ("journal", "install", "blocks", "inodes")
DB = "/var/lib/dpkg/status"
STATUS = "dpkg-query -W -f='${Status} ${Version}\\n' hello"
CHUNK = 1 << 20
ZERO = bytes(CHUNK)


class DebianGuest(c.Guest):
    def expect(self, marker, timeout=90, **kwargs):
        # Alpine ash prints '/ # ', Debian dash prints '# '.
        if marker == "/ # ":
            marker = "# "
        if marker == "# ":
            timeout = max(timeout, 360 if self.disk.stat().st_size >= 1 << 30 else 240)
        return super().expect(marker, timeout, **kwargs)


def kernel(args, path):
    image = args.image/"glenda.img"
    boot = c.read(args.image/"boot.index")
    fat = media.read(image, "Glenda/kernel.fatelf")
    require(media.read(image, "Glenda/boot.index") == (args.image/"boot.index").read_bytes()
            and hashlib.sha256(fat).hexdigest() == boot["sha256"]
            and struct.unpack_from("<IH", fat) == (0x1F0E70FA, 1), "wrong kernel container")
    slices = [struct.unpack_from("<HBBBBHQQ", fat, 8+24*i) for i in range(fat[6])]
    (machine, abi, version, width, endian, zero, offset, length), = [
        row for row in slices if row[0] == c.ARCH[args.arch][1]]
    require((abi,version,width,endian,zero)==(0,0,2,1,0) and offset % 4096 == 0
            and 64 < length <= len(fat)-offset, "invalid kernel slice")
    path.write_bytes(fat[offset:offset+length])
    symbols = sp.check_output(["nm", path])
    match = re.search(rb"^([0-9a-f]+) [tT] glenda_committed$", symbols, re.M)
    require(match, "missing commit breakpoint")
    return dict(sha256=c.digest(path), address=int(match[1],16))


def snapshot(args, disk, out, name):
    """Record only changed chunks. Offline replay recreates and hashes each disk."""
    delta = out/(name+".delta")
    size = args.disk.stat().st_size
    if args.replay:
        require(delta.stat().st_size < 32*CHUNK, "oversized trial delta")
        with args.disk.open("rb") as src, delta.open("rb") as data, disk.open("wb") as dst:
            for _ in range(size//CHUNK):
                n, = struct.unpack("<I", data.read(4))
                require(n <= 2*CHUNK, "malformed chunk")
                block = src.read(CHUNK)
                if n:
                    decoder = zlib.decompressobj()
                    block = decoder.decompress(data.read(n), CHUNK+1)
                    require(decoder.eof and not decoder.unused_data, "invalid compressed record")
                require(len(block)==CHUNK, "truncated disk block")
                if block == ZERO:
                    dst.seek(CHUNK, os.SEEK_CUR)
                else:
                    dst.write(block)
            require(not data.read(1), "unexpected delta trailer")
            dst.truncate(size)
    else:
        with args.disk.open("rb") as src, disk.open("rb") as current, delta.open("xb") as data:
            for _ in range(size//CHUNK):
                block = current.read(CHUNK)
                packed = b"" if src.read(CHUNK)==block else zlib.compress(block, 1)
                require(data.tell()+4+len(packed) < 32*CHUNK, "excessive fault image")
                data.write(struct.pack("<I",len(packed))+packed)
    private_copy(disk)
    if args.replay and (name != "interrupted" or args.case in ("blocks","inodes")):
        # The crash image must reach Glenda without a host-side fsck or replay.
        c.check_fs(disk,disk.parent/"replay.fsck")
    return c.digest(disk)


def resources(disk):
    with disk.open("rb") as f:
        f.seek(1036)
        blocks, inodes = struct.unpack("<II", f.read(8))
    return dict(blocks=blocks, inodes=inodes)


def seed(disk, case):
    free = resources(disk)
    if case == "inodes":
        remaining = free["inodes"]-8
        lines = []
        while remaining > 0:
            folder = "/var/tmp/fill"+str(remaining)
            lines.append("mkdir "+folder)
            remaining -= 1
            for j in range(min(128,remaining)):
                lines.append(f"write /dev/null {folder}/{j}")
                remaining -= 1
        sp.run(["debugfs", "-w", "-f", "-", disk], input=("\n".join(lines)+"\n").encode(),
               stdout=sp.DEVNULL, stderr=sp.PIPE, check=True)
    elif case == "blocks":
        # Reserve unwritten extents in ext4. No multi-GiB padding file on the host.
        require(free["blocks"] > 16, "insufficient free blocks")
        c.debug(disk, "write /dev/null /var/tmp/padding", True)
        c.debug(disk, f'fallocate /var/tmp/padding 0 {free["blocks"]-17}', True)
    if case in ("inodes","blocks"):
        require(0 < resources(disk)[case] <= 16, "bad exhaustion fixture")


def trial(case, token):
    if case == "journal":
        return f"echo {token} > /var/tmp/crash; sync"
    # dpkg runs this hook after --unpack and before the next configure operation.
    return ("dpkg --post-invoke='sync && printf \"%s%s\\n\" TRIAL_ PAUSED && sleep 300' "
            "--unpack "+c.DEB)


def reboot(case, token, info, database):
    if case == "journal":
        yield "replay", "cat /var/tmp/crash", token, 0
    elif case == "install":
        version = re.escape(info["fixture"]["version"])
        yield "unpacked", STATUS, "install ok unpacked "+version, 0
        yield "configure", "dpkg --configure -a", "Setting up hello .*", 0
        yield "installed", STATUS, "install ok installed "+version, 0
        yield "hello", "LC_ALL=C hello", "Hello, world!", 0
    else:
        yield "absent", STATUS, ".*no packages found matching hello.*", 1
        yield "absent-file", "test ! -e /usr/bin/hello", None, 0
    if case != "install":
        yield "unchanged", "sha256sum "+DB, database+"  "+DB, 0
    yield "audit", "dpkg --audit", "", 0
    yield "sync", "sync", None, 0


def verify_launch(folder, arch, size, breakpoint):
    launch = c.read(folder/"launch.json")
    cmd = launch["command"]
    variables = [x for x in cmd if x.startswith("if=pflash,format=raw,file=")]
    require(launch["arch"] == arch and launch["uefi"] == media.PLATFORMS[arch][1]
            and Path(cmd[0]).name == "qemu-system-"+arch
            and len(variables) == 1 and variables[0].endswith("/"+arch+"-vars.fd")
            and cmd.count("-smp") == 1 and cmd[cmd.index("-smp")+1] == "1"
            and cmd.count("-m") == 1 and cmd[cmd.index("-m")+1] == str(c.memory_mib(size))
            and cmd.count("-S") == cmd.count("-gdb") == int(breakpoint),
            "unexpected firmware, RAM or debugger")
    if breakpoint:
        require(re.fullmatch(r"unix:/tmp/[^/]+/gdb,server=on,wait=off", cmd[cmd.index("-gdb")+1]),
                "expected a private QEMU debugger socket")


def verify_cut(args, report, folder):
    raw = (folder/"serial.log").read_bytes()
    rows = c.read(folder/"input.json")
    launch, end = c.read(folder/"launch.json"), c.read(folder/"result.json")
    cmd = launch["command"]
    require([x for x in cmd if x.startswith("name=opt/glenda/cmdline,")] ==
            ["name=opt/glenda/cmdline,string="+c.cmdline("A",False)]
            and not any("snapshot=on" in x for x in cmd)
            and f"GLENDA:ROOT_DEVICE bytes={args.disk.stat().st_size}\n".encode() in c.clean(raw)
            and b"pid=1 kind=0 path=/bin/sh " in raw
            and b"GLENDA:JOURNAL status=0" in raw
            and b"GLENDA:MOUNT root=2" in raw, "unexpected power loss boot")
    require(launch["arch"]==args.arch and launch["image"]==report["image"]
            and launch["manifest"]==report["manifest"] and launch["layer"]==report["initial"]
            and end["serial"]==c.digest(folder/"serial.log") and end["returncode"]==-signal.SIGKILL
            and end["layer"]==report["interrupted"] and report["initial"] != end["layer"]
            and b"GLENDA:ENVIRONMENT_REAPED" not in raw and b"GLENDA:ENTRY" in raw
            and not re.search(rb"GLENDA:(FAIL|FAULT|DENIED|BLOCK_ERROR)",raw)
            and len(rows)==1 and rows[0]["data"]==trial(args.case,report["token"])+"\n",
            "invalid power cut")
    tail = c.clean_interval(raw, rows[0]["offset"])
    if args.case == "journal":
        log = (folder/"gdb.log").read_bytes()
        hit, = re.findall(rb"CUT pc=(0x\w+) symbol=(0x\w+) seq=(\d+) blocks=(\d+)", log)
        pc, symbol, sequence, blocks = hit
        before, crash = report["before"], report["crash"]
        require(b"Breakpoint 1, glenda_committed" in log and pc==symbol
                and int(pc,16)==report["kernel"]["address"]
                and int(sequence)==before["sequence"]==crash["sequence"]
                and int(blocks)==crash["blocks"] and crash["home_sha256"]==before["home_sha256"],
                "not a committed pre-checkpoint transaction")
    else:
        require(re.search(rb"^TRIAL_PAUSED$",tail,re.M) and b"GLENDA:COMMIT " in tail
                and b"GLENDA:FLUSH status=0" in tail and b"Unpacking hello" in tail
                and b"Setting up hello" not in tail and report["crash"]["sequence"]!=report["before"]["sequence"],
                "not an interrupted unpack")
    return end


FILL = """import errno, os, sys
inode=sys.argv[1]=='inodes'
fd=-1
try:
 if not inode: fd=os.open('/var/tmp/blocks',os.O_CREAT|os.O_WRONLY,0o600)
 for n in range(64):
  if inode: os.close(os.open('/var/tmp/inode%d'%n,os.O_CREAT|os.O_EXCL|os.O_WRONLY,0o600))
  else: assert os.write(fd,b'x'*4096)==4096
except OSError as e:
 assert e.errno==errno.ENOSPC
 print('ENOSPC',sys.argv[1],n)
else: raise AssertionError('free space remained')
finally:
 if fd>=0: os.close(fd)
"""


def pressure(args,disk,report):
    case, out = args.case,args.output
    commands = [
        ("fill",c.python_command(FILL)+" "+case,"ENOSPC "+case+" [0-9]+",0),
        ("sync-fill","sync",None,0),
        ("package","dpkg --unpack "+c.DEB,".*No space left on device.*",2),
        ("sync","sync",None,0),
    ]
    if not args.replay:
        with DebianGuest(args.arch,out/"A",disk,args.image,cmd_builder=partial(c.launch, cpus=1)) as g:
            c.boot_prompt(g,"# ",240)
            c.execute(g,commands)
            g.send("exit 0")
            g.finish(timeout=300)
        c.check_fs(disk,out/"attempt.fsck")
    c.verify_fs((out/"attempt.fsck").read_bytes())
    report["interrupted"] = snapshot(args,disk,out,"interrupted")
    trial_result = c.inspect(out/"A","A",commands,args.arch,report["initial"],report["image"],
                             report["manifest"],disk.stat().st_size,False)
    print(trial_result["checks"])
    free = resources(disk)
    other = "inodes" if case=="blocks" else "blocks"
    require(set(trial_result["checks"].values())=={"pass"}
            and report["interrupted"]==trial_result["after"]
            and 0 < report["free"][case] <= 16 and free[case]==0 and free[other]>1024,
            "wrong resource exhaustion")
    report.update(attempt=trial_result, exhausted=free)


def run(args):
    os.umask(0o077)
    info = c.validate(args.arch,args.disk,True)
    size = args.disk.stat().st_size
    c.memory_mib(size)
    out, case = args.output, args.case
    if not args.replay:
        out.mkdir(mode=0o700, parents=True, exist_ok=False)
    saved = c.read(out/"report.json") if args.replay else {}
    token = saved.get("token", "glenda_"+secrets.token_hex(16))
    require(re.fullmatch("glenda_[a-f0-9]{32}",token),"bad token")
    database = hashlib.sha256(c.debug(args.disk, "cat "+DB)).hexdigest()
    report = dict(arch=args.arch, case=case, source=info["initial_sha256"], database=database,
                  token=token, image=c.digest(args.image/"glenda.img"), manifest=c.digest(args.image/"boot.index"))
    with tempfile.TemporaryDirectory(dir="/tmp") as tmp:
        disk = Path(tmp)/"private.ext4"
        elf = disk.parent/"kernel.elf"
        if case == "journal":
            report["kernel"] = kernel(args,elf)
        if not args.replay:
            c.copy_layer(args.disk,disk)
            private_copy(disk)
            seed(disk,case)
            c.check_fs(disk,out/"initial.fsck")
        report["initial"] = snapshot(args,disk,out,"initial")
        c.verify_fs((out/"initial.fsck").read_bytes())
        report["before"] = recovery.inspect(disk)
        report["free"] = resources(disk)
        if case in ("journal", "install"):
            require(report["source"]==report["initial"],"unexpected changes before boot")
            if not args.replay:
                sock = disk.parent/"gdb"
                extra = ["-S","-gdb",f"unix:{sock},server=on,wait=off"] if case=="journal" else ()
                with DebianGuest(args.arch,out/"A",disk,args.image,cmd_builder=partial(c.launch, cpus=1),extra=extra) as g:
                    if case=="journal":
                        recovery.cut(g,sock,elf,token)
                    else:
                        c.boot_prompt(g,"# ",240)
                        g.send(trial(case,token))
                        g.expect("TRIAL_PAUSED",180)
                        g.proc.kill()
                        require(g.proc.wait(timeout=10)==-signal.SIGKILL,"failed power cut")
            report["interrupted"] = snapshot(args,disk,out,"interrupted")
            report["crash"] = recovery.inspect(disk,(token+"\n").encode()) if case=="journal" else recovery.inspect(disk,mounted=True)
            report["attempt"] = verify_cut(args,report,out/"A")
        else:
            pressure(args,disk,report)
        verify_launch(out/"A", args.arch, size, case=="journal")
        commands = list(reboot(case,token,info,database))
        if not args.replay:
            print("restart",case)
            with DebianGuest(args.arch,out/"B",disk,args.image,cmd_builder=partial(c.launch, cpus=1)) as g:
                c.boot_prompt(g,"# ",240)
                c.execute(g,commands)
                g.send("exit 0")
                g.finish(timeout=300)
            c.check_fs(disk,out/"final.fsck")
        verify_launch(out/"B", args.arch, size, False)
        report["final"] = snapshot(args,disk,out,"final")
        c.verify_fs((out/"final.fsck").read_bytes())
        report["after"] = recovery.inspect(disk)
        observed = c.inspect(out/"B","A",commands,args.arch,report["interrupted"],report["image"],
                             report["manifest"],disk.stat().st_size,False)
        print(observed["checks"])
        require(set(observed["checks"].values())=={"pass"} and observed["after"]==report["final"]
                and b"GLENDA:JOURNAL status=0" in (out/"B/serial.log").read_bytes(), "restart failed")
        report["restart"] = observed
        if case=="journal":
            require(report["after"]["sequence"]!=report["crash"]["sequence"],"missing journal replay")
        if case=="install":
            packages = {**info["packages"], "hello":info["fixture"]["version"]}
            c.verify_packages(c.debug(disk,"cat "+DB),dict(arch=args.arch,packages=packages))
        else:
            require(hashlib.sha256(c.debug(disk,"cat "+DB)).hexdigest()==database,"changed database")
    require(c.digest(args.disk)==report["source"],"changed baseline")
    report.update(status="pass", publication="never")
    if args.replay:
        require(report==saved,"replay mismatch")
    else:
        c.record(out/"report.json",report)
    print("PASS",case,out)


if __name__=="__main__":
    p=argparse.ArgumentParser(description=__doc__)
    p.add_argument("arch",choices=c.ARCH)
    p.add_argument("case",choices=CASES)
    for name in ("disk","image","output"):
        p.add_argument("--"+name,type=Path,required=True)
    p.add_argument("--replay",action="store_true")
    run(p.parse_args())
