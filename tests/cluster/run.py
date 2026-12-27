#!/usr/bin/env python3
"""Three independent UEFI guests on an isolated Ethernet bridge.

The harness provisions test identities, starts/stops machines and observes
their serial evidence. It never terminates a Portal or a Raft connection.
"""
import argparse
import base64
import contextlib
import datetime as dt
import hashlib
import http.client
import json
import os
from pathlib import Path
import re
import secrets
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import ec
from cryptography.x509.oid import ExtendedKeyUsageOID, NameOID

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "boot"))
from qemu_platform import PLATFORMS, add_cpus, devices, firmware
from evidence import check_topology, check_go_smp

NODES = (1, 2, 3)
MOVES = ("move", "move-queued", "move-claim")
SHARED = (*MOVES, "persona", "nginx", "linux-nginx")
ONLINE = re.compile(rb"GLENDA:NODE online id=(\d+) boot=(\d+) leader=(\d+) term=(\d+) "
                    rb"commit=(\d+) applied=(\d+) version=(\d+) profile=(\d+)")
FATAL = (b"GLENDA:NODE failure", b"GLENDA:FAIL", b"native fault", b"fatal error:",
         b"Kernel panic", b"GLENDA:NATIVE EXIT", b"linux-persona")
MIB = 1 << 20


def manifest_name(cluster):
    data = b"GCM-manifest-v1" + bytes(cluster) + struct.pack("<Q", 1)
    for i in NODES:
        name = f"node{i}.glenda.test".encode("ascii")
        data += struct.pack("<Q", i) + (struct.pack("<Q", len(name)) + name)*2 + b"\x03"
    digest = hashlib.sha256(data).hexdigest()
    return f"{digest[:32]}.{digest[32:]}.manifest.glenda.test"


def test_identities():
    now = dt.datetime.now(dt.timezone.utc)
    def certificate(name, issuer=None, signer=None):
        key = ec.generate_private_key(ec.SECP256R1())
        subject = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, name)])
        cert = (x509.CertificateBuilder().subject_name(subject)
                .issuer_name(issuer or subject).public_key(key.public_key())
                .serial_number(x509.random_serial_number())
                .not_valid_before(now - dt.timedelta(days=1))
                .not_valid_after(now + dt.timedelta(days=2))
                .add_extension(x509.BasicConstraints(ca=issuer is None, path_length=None), critical=True))
        if issuer:
            cert = (cert.add_extension(x509.SubjectAlternativeName([x509.DNSName(name), x509.DNSName(manifest_name(cluster))]), critical=False)
                    .add_extension(x509.ExtendedKeyUsage([ExtendedKeyUsageOID.CLIENT_AUTH,
                                                          ExtendedKeyUsageOID.SERVER_AUTH]), critical=True))
        return cert.sign(signer or key, hashes.SHA256()), key

    def encode(value):
        return base64.b64encode(value).decode("ascii")

    ca, key = certificate("Glenda local QEMU test")
    members = {}
    cluster = list(secrets.token_bytes(16))
    for i in NODES:
        cert, private = certificate(f"node{i}.glenda.test", ca.subject, key)
        pem = serialization.Encoding.PEM
        members[i] = dict(Self=i, Cluster=cluster, CA=encode(ca.public_bytes(pem)),
                          Certificate=encode(cert.public_bytes(pem)),
                          Private=encode(private.private_bytes(pem, serialization.PrivateFormat.PKCS8,
                                                               serialization.NoEncryption())))
    return members


def build(opts, members, scratch, fresh, profile=0, fabric=None):
    private = getattr(opts, "private_memory", False)
    workload = opts.workload if not fresh or opts.cold_only else "membership"
    if opts.workload=="cuts" and not opts.cold_only:
        workload="cuts-hold" if fresh else "cuts-resume"
    if workload in ("async",*MOVES):
        apps = scratch / "apps"
        apps.mkdir()
        for arch in PLATFORMS:
            subprocess.run(["bash",str(HERE.parent/"native/build.sh"),arch,str(apps/arch),"--"+workload],check=True)
    for i in NODES:
        root = scratch / f"root-{i}"
        shutil.copytree(opts.root, root)
        config = root / "etc/glenda"
        config.mkdir(parents=True, exist_ok=True)
        go_smp = getattr(opts, "go_smp", False)
        (config / "runtime").write_bytes(b"go-cluster-smp-v1\n" if go_smp else b"go-v1\n")
        (config / "services").write_bytes(b"cluster-v1\n")
        (config / "node").write_bytes(bytes([i]))
        if workload in ("async",*MOVES):
            for arch in PLATFORMS:
                dest=root / arch / "bin/work"
                dest.parent.mkdir(parents=True,exist_ok=True)
                shutil.copyfile(apps/arch,dest)
            if i==1 or i==2 and workload in MOVES:
                kind = b"move-private-v1\n" if private else b"move-v1\n"
                (config/"application").write_bytes(b"async-v1\n" if workload=="async" else kind)
        if workload=="nginx" and i in (1,2):
            import web
            web.install(opts,root,PLATFORMS)
        spec = dict(members[i], Fresh=fresh, Profile=profile, Workload=workload,
                    IsolatedRC=profile==1,Transfer=opts.transfer,Web=opts.web)
        if go_smp:
            spec["GoSMP"] = opts.cpus
        if workload == "nginx" and i in (1, 2) and opts.web_libc:
            spec["WebLibc"] = True
            if opts.web_shared_words:
                spec["WebShared"] = True
        if workload == "nginx" and i in (1, 2) and opts.web_faults:
            spec["WebFaults"] = True
        if fabric and i in (1, 2):
            spec["App"] = list(fabric.space)
            if workload in MOVES and opts.fs_handles:
                spec["FSHandles"] = opts.fs_handles
                (config/"fs-handles").write_bytes(opts.fs_handles.to_bytes(8, "little"))
            if private and workload in MOVES:
                spec["PrivateMemory"] = True
                if opts.private_holds:
                    spec["PrivateHolds"] = True
                    if i == 1:
                        (config/"private-admission").write_bytes(b"holds-v1\n")
        (config / "node.json").write_text(json.dumps(spec))
        if fabric:
            fabric.install(i, root, opts.glenda)
            if workload in ("persona","linux-nginx") and i in (1,2):
                from persona.control import install
                install(root,i,opts.glenda,opts.arch,opts.web_root if workload=="linux-nginx" else None,opts.linux_sendfile)
        # Keep all artifacts containing the test certificate and private key
        # inside this launch's private TemporaryDirectory.
        output = scratch / f"image-{i}"
        cmd = [str(opts.glenda), "--offline", "--config", opts.arch + "-uefi-base", "image",
               "--rootfs", str(root), "--image-dir", str(output)]
        if opts.dev_slice:
            cmd.append("--dev-slice")
        if not opts.debug:
            cmd.append("--release")
        result = subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
        log = opts.report / f"build-{scratch.name}-{i}.log"
        log.write_bytes(result.stdout)
        result.check_returncode()
        disk = Path(os.fsdecode(result.stdout.splitlines()[-1])).resolve(strict=True)
        dest = scratch / f"esp-{i}.img"
        if disk != (output / "glenda.img").resolve(strict=True):
            raise RuntimeError("unexpected image location")
        disk.rename(dest)
        print("assembled", scratch.name, opts.arch, i, flush=True)


def volumes(scratch,opts):
    for i in NODES:
        disk = scratch / f"disk-{i}.raw"
        with disk.open("xb") as f:
            f.truncate(256*MIB)
    files = scratch / "volume"
    files.mkdir()
    (files / "input").write_bytes(bytes(i % 251 for i in range(20480)))
    (files / "handoff").write_bytes(b"a" * 4096)
    if opts.workload=="nginx":
        import web
        web.provision(opts,files)
    layout = ["-N65536", "-G2", "-O", "^orphan_file,^metadata_csum_seed"] if opts.workload in ("handles", "review") else []
    subprocess.run(["mke2fs", "-q", "-F", "-t", "ext4", "-b", "4096", *layout,
                    "-E", f"offset={32*MIB},lazy_itable_init=0,lazy_journal_init=0",
                    "-d", str(files), str(disk), str(224*MIB//4096)], check=True)


def link(*args):
    subprocess.run(["ip", *args], check=True)


def bridge():
    # sysfs may still be mounted from the parent network namespace.
    if {name for _, name in socket.if_nameindex()} != {"lo"}:
        raise RuntimeError("an empty, private Linux network namespace is required")
    link("link", "set", "lo", "up")
    link("link", "add", "gl-br", "type", "bridge")
    link("addr", "add", "10.65.0.254/24", "dev", "gl-br")
    link("link", "set", "gl-br", "up")
    for i in NODES:
        name = f"gl-tap{i}"
        link("tuntap", "add", "dev", name, "mode", "tap")
        link("link", "set", name, "master", "gl-br")
        link("link", "set", name, "up")


class Guests:
    def __init__(self, opts, root, phase):
        self.opts, self.root, self.phase = opts, root, phase
        self.cpus = getattr(opts, "cpus", 1)  # Persona runners also use Guests.
        self.live, self.logs = {}, {}
        self.clocks, self.recordings = {}, {}

    def start(self, i, more=()):
        variables = self.root / self.phase / f"vars-{i}"
        variables.mkdir()
        esp = self.root / self.phase / f"esp-{i}.img"
        cmd = firmware(self.opts.arch, esp, variables, self.cpus)
        if getattr(self.opts,"bench",None):
            self.machine = {flag[1:]:cmd[cmd.index(flag)+1]
                            for flag in ("-machine","-cpu","-accel","-smp","-m") if flag in cmd}
        args = devices(self.opts.arch, self.root / f"disk-{i}.raw",
                       f"tap,id=net0,ifname=gl-tap{i},script=no,downscript=no")
        cmd += [s.replace("52:54:00:12:34:56", f"52:54:00:41:00:0{i}") for s in args]
        cmd.extend(more)
        self.logs[i] = self.opts.report / f"{self.phase}-{i}.log"
        if getattr(self.opts, "fs_handles", None) and i in (1, 2):
            from serial_clock import SerialClock
            self.logs[i].touch()
            self.live[i] = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                            stdin=subprocess.DEVNULL)
            self.clocks[i] = SerialClock(self.live[i].stdout, self.logs[i])
            return
        with self.logs[i].open("wb") as log:
            self.live[i] = subprocess.Popen(cmd, stdout=log, stderr=subprocess.STDOUT,
                                             stdin=subprocess.DEVNULL)

    def stop(self, i):
        if proc := self.live.pop(i, None):
            proc.terminate()
            try:
                proc.wait(8)
            except subprocess.TimeoutExpired:
                proc.kill()
                proc.wait()
                raise
            finally:
                if clock := self.clocks.pop(i, None):
                    self.recordings[str(i)] = clock.finish(self.logs[i])

    def check(self, i):
        data = self.logs[i].read_bytes()
        fatal=FATAL[:-1] if self.opts.workload in ("persona","linux-nginx") and i in (1,2) else FATAL
        if self.opts.web_libc and b"GLENDA:LIBC failure" in data:
            raise RuntimeError(f"libc-move failed on {i}, see {self.logs[i]}")
        if any(x in data for x in fatal) or self.live[i].poll() is not None:
            raise RuntimeError(f"failed guest {i}, see {self.logs[i]}")
        return data

    def online(self):
        limit = time.monotonic() + self.opts.timeout
        while time.monotonic() < limit:
            group = {}
            for i in self.live:
                data = self.check(i)
                rows = ONLINE.findall(data)
                if not rows or data.rfind(b"GLENDA:NODE changed") > data.rfind(b"GLENDA:NODE online"):
                    continue
                node, boot, leader, term, commit, applied, version, profile = map(int, rows[-1])
                if node != i or not boot or leader not in self.live or not (0 < applied <= commit) or profile != self.opts.profile:
                    raise RuntimeError(f"inconsistent progress in {self.logs[i]}")
                check_topology(data, i, self.cpus)
                group[i] = dict(boot=boot, leader=leader, term=term, commit=commit,
                                applied=applied, version=version, profile=profile)
            if len(group)==3 and len({d["leader"] for d in group.values()})==1:
                if len({d["boot"] for d in group.values()})!=3:
                    raise RuntimeError("boot registrations are not unique")
                return group
            time.sleep(.15)
        raise TimeoutError(f"no common healthy membership in {self.opts.report}")

    def wait_for(self, markers):
        deadline = time.monotonic() + self.opts.timeout
        pending = dict(markers)
        while time.monotonic() < deadline:
            for i in self.live:
                data = self.check(i)
                if i in pending and all(m in data for m in pending[i]):
                    del pending[i]
            if not pending:
                return
            time.sleep(.1)
        raise TimeoutError(f"missing evidence {pending!r}")

    def handoff(self, fabric):
        workload=self.opts.workload
        markers={
            1: [b"GLENDA:HANDOFF A COMMIT old-flush=denied", b"GLENDA:HANDOFF A ready-to-stop volume-only",
                b"GLENDA:REVIEW gate=", f"GLENDA:NODE completed id=1 workload={workload}".encode()],
            2: [b"GLENDA:HANDOFF B active mount=8 volume=42 waiting-for-A"],
            3: [b"GLENDA:HANDOFF C writer=B volume=42 mount=8"],
        }
        if workload=="handoff":
            markers[1].extend([b"GLENDA:TCP A released sub=1", b"passes=2 local-services=2"])
            markers[2].append(b"GLENDA:TCP B inherited sub=1")
            self.wait_for({3:[b"GLENDA:TCP C listening port=8080"]})
            with socket.create_connection(("10.65.0.3",8080),timeout=self.opts.timeout) as stream:
                old=stream.getsockname()
                get(stream,"first",b"Glenda-A\n",True)
                self.withdraw(markers,fabric)
                get(stream,"next",b"Glenda-B\n",False)
                if stream.getsockname()!=old:
                    raise RuntimeError("old stream was replaced")
            with socket.create_connection(("10.65.0.3",8080),timeout=self.opts.timeout) as stream:
                new=stream.getsockname()
                if old==new:
                    raise RuntimeError("unexpected local TCP port reuse")
                get(stream,"new",b"Glenda-new\n",False)
            self.wait_for({2:[b"GLENDA:TCP B complete old=1 new=2"]})
        else:
            self.withdraw(markers,fabric)
        self.wait_for({2: [b"GLENDA:HANDOFF B A-disconnected ext4 read-write-sync-reopen",
                           f"GLENDA:NODE completed id=2 workload={workload}".encode()]})
        a = re.search(rb"old-flush=denied inode=(\d+) offset=8\b", self.logs[1].read_bytes())
        b = re.search(rb"read-write-sync-reopen inode=(\d+) offset=16\b", self.check(2))
        if not a or not b or a[1] != b[1]:
            raise RuntimeError("lost the open inode or its offset")
        result=dict(inode=int(a[1]), offsets=[8,16], source_stopped=True)
        if workload in ("handles", "review"):
            import handles
            result.update(handles.verify({i: self.logs[i].read_bytes() for i in NODES}, workload))
        if workload=="handoff":
            result["tcp"]=dict(old=old,new=new,paths=["/first","/next","/new"])
        return result

    def withdraw(self,markers,fabric):
        self.wait_for(markers)
        if b"A-disconnected ext4" in self.check(2):
            raise RuntimeError("target wrote before the source stopped")
        self.stop(1)
        if fabric:
            fabric.stop_source()

    def partition(self,rc):
        def wait(name):
            self.wait_for({i:[f"GLENDA:PARTITION {name} id={i}".encode()] for i in NODES})
        wait("saturated")
        wait("armed")
        start=time.monotonic()
        try:
            for i in NODES:
                if rc:
                    rc.nic.link(i, False)
                else:
                    link("link","set",f"gl-tap{i}","down")
            wait("rc-lost" if rc else "expired")
        finally:
            for i in NODES:
                if rc:
                    rc.nic.link(i, True)
                else:
                    link("link","set",f"gl-tap{i}","up")
        elapsed=time.monotonic()-start
        wait("recovered")
        for i in NODES:
            for stage in ([1,3] if rc else [1,2,3]):
                expected="false" if stage==2 else "true"
                marker=f"GLENDA:PARTITION admission id={i} stage={stage} eligible={expected} grant={expected} transfer={expected}"
                if marker.encode() not in self.check(i):
                    raise RuntimeError("missing direct grant evidence: "+marker)
        return dict(seconds=elapsed,nodes=3,transport="RXE" if rc else "tap",old_sid="denied")

    def move(self):
        workload=self.opts.workload
        private = self.opts.private_memory
        wanted={
            1:[b"GLENDA:APP stopped pid=2 tid=2 pc=0x1f020 outstanding=0",
               b"GLENDA:MOVE stopped node=1 runGen=1",
               b"GLENDA:MOVE private copied" if private else b"GLENDA:MOVE mappings joined",
               b"GLENDA:MOVE decided runGen=2 owner=2",b"GLENDA:MOVE source retired without exit",
               b"GLENDA:APP retired pid=2 exit=false",b"AsyncFile discard accepted receipt",
               b"Port consumer drained handle=43 claim=1"],
            2:[b"GLENDA:APP ext4 file=/input bytes=20480 volume-node=3",
               f"requested=65536 prefix=20480 mode={self.opts.transfer}".encode(),
               b"GLENDA:MOVE staged stopped node=2",b"GLENDA:APP resumed pid=2 tid=2 runGen=2 window=2",
               b"GLENDA:MOVE activated node=2 runGen=2",b"generation=2 known=true started=true",
               b"GLENDA:APP verified status=0",b"GLENDA:PROCESS exit pid=2 status=0"],
        }
        if workload!="move":
            wanted[1].append(b"GLENDA:PORT frozen P=1 R=0 "+(b"Q=1 L=0 claim=0" if workload=="move-queued" else b"Q=0 L=1 claim=2"))
            wanted[2].extend([b"GLENDA:PORT active generation=2",b"Port acknowledged handle=44 claim=2"])
        for i in (1,2):
            wanted[i].append(f"GLENDA:NODE completed id={i} workload={workload}".encode())
        self.wait_for(wanted)
        a,b=self.check(1),self.check(2)
        if b"GLENDA:PROCESS exit pid=2 " in a or b.count(b"GLENDA:APP resumed pid=2")!=1 or b.count(b"GLENDA:PROCESS exit pid=2 ")!=1 or b.count(b"AsyncFile one read")!=1:
            raise RuntimeError("duplicate execution, exit or file operation")
        if private:
            from private_memory import verify
            return verify(a, b, workload, self.opts.transfer, self.opts.private_holds)
        joined=re.search(rb"mappings joined bytes=(\d+) entries=(\d+)",a)
        ranges=[re.findall(rb"GLENDA:APP joined node=\d va=([0-9a-fx]+) bytes=(\d+) manager=(\d+)",log) for log in (a,b)]
        if not joined or ranges[0]!=ranges[1] or len(ranges[0])!=int(joined[2]) or sum(int(r[1]) for r in ranges[0])!=int(joined[1]) or int(joined[1])<18*MIB:
            raise RuntimeError("different or incomplete shared maps")
        return dict(variant=workload,pid=2,tid=2,run_gen=2,mode=self.opts.transfer,mapped=int(joined[1]),ranges=int(joined[2]),exits=1,reads=1)

    def native(self):
        self.wait_for({
            1: [b"AsyncFile discard accepted receipt",b"Port discard Take receipt",
                b"Port consumer drained handle=43 claim=1",b"Port acknowledged handle=44 claim=2",
                b"GLENDA:APP verified status=0",b"GLENDA:NODE completed id=1 workload=async"],
            2: [b"GLENDA:APP ext4 file=/input bytes=20480 volume-node=3",
                f"requested=65536 prefix=20480 mode={self.opts.transfer}".encode()],
        })
        if self.check(2).count(b"AsyncFile one read")!=1:
            raise RuntimeError("async operation was not executed exactly once")
        return dict(requested=65536,prefix=20480,mode=self.opts.transfer,reads=1)

    def __enter__(self):
        return self

    def __exit__(self, *_):
        # A slow or failed shutdown must not leave the other nodes running
        # with deleted backing files when the temporary directory retires.
        with contextlib.ExitStack() as cleanup:
            for i in tuple(self.live):
                cleanup.callback(self.stop, i)


def get(stream,path,body,keep):
    # The test client owns exactly this socket. HTTPConnection would be
    # allowed to reconnect internally if it observed a server disconnect.
    stream.sendall(f"GET /{path} HTTP/1.1\r\nHost: glenda\r\n\r\n".encode("ascii"))
    with http.client.HTTPResponse(stream) as response:
        response.begin()
        expected = "keep-alive" if keep else "close"
        if (response.status!=200 or response.version!=11 or
            response.getheader("Connection")!=expected or
            response.length!=len(body) or response.read()!=body):
            raise RuntimeError(f"HTTP continuity failure at /{path}")
    print("HTTP",path,stream.getsockname(),body.strip(),flush=True)


def verify_volume(opts, scratch, handoff=None):
    path = scratch / "postflight.ext4"
    with (scratch / "disk-3.raw").open("rb") as disk, path.open("xb") as image:
        disk.seek(32*MIB)
        shutil.copyfileobj(disk, image, MIB)
    check = subprocess.run(["e2fsck","-fn",str(path)],stdout=subprocess.PIPE,stderr=subprocess.STDOUT)
    (opts.report / "e2fsck.log").write_bytes(check.stdout)
    check.check_returncode()
    if opts.workload in ("handles", "review"):
        import handles
        return handles.check_disk(path, handoff, opts.report)
    data = subprocess.check_output(["debugfs","-R","cat /handoff",str(path)])
    if data != b"Glenda-AGlenda-B" + b"a"*(4096-16):
        raise RuntimeError("ext4 data mismatch on disk C")
    return hashlib.sha256(data).hexdigest()


def run_phase(opts,scratch,result,phase,rc):
    with_actors = opts.cold_only or phase == "recovered"
    result["esp"][phase] = {}
    for i in NODES:
        with (scratch / phase / f"esp-{i}.img").open("rb") as src:
            result["esp"][phase][i] = hashlib.file_digest(src, "sha256").hexdigest()
    with Guests(opts,scratch,phase) as guests:
        for i in NODES:
            guests.start(i, rc.deployment.qemu(i) if rc else ())
        online = guests.online()
        if result["boots"] and any(d["boot"]<=result["boots"][0][i]["boot"] for i,d in online.items()):
            raise RuntimeError("old boot identity reused")
        result["boots"].append(online)
        print(phase,online,flush=True)
        guests.wait_for({i: [f"GLENDA:VECTORS verified node={i} profile={opts.profile} count={4+8*opts.profile}".encode()] for i in NODES})
        if getattr(opts, "go_smp", False):
            guests.wait_for({i: [b"GLENDA:NODE_SMP ", b"GLENDA:NODE go-smp "] for i in NODES})
            result.setdefault("go_smp", {})[phase] = {
                i: check_go_smp(guests.check(i), i, opts.cpus) for i in NODES
            }
        if rc and opts.profile:
            rc.active()
        if with_actors and opts.workload in ("volume","handoff","handles","review"):
            result["handoff"] = guests.handoff(rc)
        elif with_actors and opts.workload in MOVES:
            result["application"]=guests.move()
            print("verified move",result["application"],flush=True)
        elif opts.workload=="cuts":
            state="paused" if not with_actors else "complete"
            guests.wait_for({i:[f"GLENDA:CUTS {state} id={i} boot={online[i]['boot']}".encode()] for i in NODES})
            if phase=="fresh":
                required=[b"GLENDA:CUTS quota id=1 source=24 duplicate=stable changed=denied last=1 permit=withheld release=once",
                          f"GLENDA:CUTS revoke id=1 paths=4 partial=blocked late=denied independent=active mode={1+opts.profile}".encode()]
                if opts.cold_only:
                    required.append(b"GLENDA:CUTS handoff id=1 points=8 reopen=16 writer=42 stale=denied duplicate24=stable")
                    for i,point in zip([2,3,1,2,3,3,2,1],("prepare","seal","commit","accept","external","grant","activate","receipt")):
                        for saved in ("false","true"):
                            marker=f"GLENDA:CUTS reopen id={i} point={point} persisted={saved}".encode()
                            if guests.check(i).count(marker)!=1:
                                raise RuntimeError("missing or duplicate reopen: "+str(marker))
                guests.wait_for({1:required})
                import cuts
                result["flow"] = cuts.verify_flow({i: guests.check(i) for i in NODES},
                                                  online[1]["boot"], online[3]["boot"], online[1]["version"])
            else:
                guests.wait_for({i:[f"GLENDA:CUTS recovered id={i} old={result['boots'][0][i]['boot']} boot={online[i]['boot']} old_authority=denied".encode()] for i in NODES})
            if not opts.cold_only:
                import cuts
                logs = {i: guests.check(i) for i in NODES}
                source = result["boots"][0][1]["boot"]
                count = cuts.verify(logs, source, phase == "recovered")
                result.setdefault("held_operations", {})[phase] = count
                result["budget"] = cuts.verify_budget(logs, source, result.get("budget"))
            result.setdefault("cuts",{})[phase]=state
            print("verified control",phase,state,flush=True)
        elif with_actors and opts.workload=="nginx":
            import web
            if opts.web_libc:
                import libc_move
                result["libc_move"]=libc_move.exercise(guests,rc)
                print("verified distributed libc",flush=True)
            else:
                result["nginx"]=web.exercise(guests,rc)
                print("verified Nginx",result["nginx"]["tasks"],flush=True)
                if opts.web_faults:
                    import web_faults
                    result["interruptions"] = web_faults.verify(guests.logs[1].read_bytes(), guests.check(2))
                if opts.bench:
                    web.measure(guests,result)
        elif with_actors and opts.workload=="pairs":
            import pairs
            guests.wait_for({i: [f"GLENDA:NODE completed id={i} workload=pairs".encode()] for i in NODES})
            result["pairs"] = pairs.verify({i: guests.check(i) for i in NODES}, online, opts.profile)
            print("verified Word requeue", result["pairs"], flush=True)
        elif with_actors and opts.workload=="partition":
            result["partition"]=guests.partition(rc)
            print("verified partition",result["partition"],flush=True)
        elif with_actors and opts.workload in ("persona","linux-nginx"):
            guests.wait_for({i:[f"GLENDA:NODE completed id={i} workload={opts.workload}".encode()] for i in NODES})
            from persona.control import verify
            result["persona"]=verify(guests)
        elif with_actors and opts.workload == "async":
            result["application"]=guests.native()
            print("verified async",result["application"],flush=True)
        if rc:
            sampled=rc.sample("final")
            if with_actors and opts.profile and opts.workload == "pairs":
                pairs.check_direct(sampled)
            if not opts.profile and any(any(lane.values()) for obj in sampled.values() for lane in obj["lanes"].values()):
                raise RuntimeError("unexpected RC transfer in TLS-only scenario")
            result["rxe"][phase] = rc.data
    if opts.fs_handles:
        result["serial_clock"] = guests.recordings
        result["fs_handles"] = opts.fs_handles
    if with_actors and opts.workload=="nginx" and opts.web==12:
        result["libc_move" if opts.web_libc else "nginx"]["volume_sha256"] = verify_volume(opts,scratch)
    if with_actors and opts.workload in ("volume","handoff","handles","review"):
        result["handoff"]["file_sha256"] = verify_volume(opts,scratch,result["handoff"])
        print("verified ext4",result["handoff"],flush=True)


def control_inputs(opts):
    # Name the actual guest executables alongside the kernel digest. Never
    # export the personalized images, embedded node certificates or keys.
    def sha(path):
        with path.open("rb") as f:
            return hashlib.file_digest(f, "sha256").hexdigest()

    revision = os.getenv("GLENDA_REVISION")
    if revision and not re.fullmatch("[a-f0-9]{40}", revision):
        raise ValueError("invalid GLENDA_REVISION")
    arches = (opts.arch,) if opts.dev_slice else PLATFORMS
    return dict(revision=revision, launcher=sha(opts.glenda),
                init={arch: sha(opts.root / arch / "init") for arch in arches})


def exercise(opts, scratch):
    bridge()
    result = {"arch": opts.arch, "cpus_per_vm": opts.cpus, "boots": [], "workload":opts.workload, "esp": {}, "rxe":{},
              "qemu": subprocess.check_output(["qemu-system-"+opts.arch,"--version"],text=True).splitlines()[0]}
    if opts.go_smp or opts.workload in ("handles", "review", "partition", "cuts", "pairs", *MOVES):
        result["build"] = control_inputs(opts)
    if opts.rxe:
        from rxe import IsolatedRC
        members = test_identities()
    for phase in (["fresh"] if opts.cold_only else ["fresh","recovered"]):
        with (IsolatedRC(opts,scratch / phase) if opts.rxe else contextlib.nullcontext()) as rc:
            if rc:
                build(opts,members,scratch / phase,phase=="fresh",opts.profile,rc.deployment)
            run_phase(opts,scratch,result,phase,rc)
        for i in NODES:
            with (scratch / f"disk-{i}.raw").open("rb") as volume:
                if not volume.read(512).startswith(b"GND1"):
                    volume.seek(4*MIB)
                    if not volume.read(512).startswith(b"GND1"):
                        raise RuntimeError("missing stable member record")
    if "build" in result and result["build"] != control_inputs(opts):
        raise RuntimeError("launcher or guest executables changed during trial")
    (opts.report/"membership.json").write_text(json.dumps(result,indent=2)+"\n")
    if opts.bench:
        import bench
        bench.finish(opts)


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("arch",choices=PLATFORMS)
    add_cpus(parser, default=1)
    parser.add_argument("--go-smp", action="store_true", help="run multi-M Go membership on each TLS node (requires --cpus >= 2 and --smp binaries)")
    parser.add_argument("--report",type=Path,required=True)
    parser.add_argument("--web",type=int,choices=(0,4,12),default=0,help="Nginx movement policy (0 local, 4 safepoints, 12 migratable waits)")
    parser.add_argument("--web-faults",action="store_true",help="interrupt migration and handoff receipts in the Nginx evacuation trial")
    parser.add_argument("--web-shared-words",action="store_true",help="exercise shared Word requeue in the libc movement workload")
    parser.add_argument("--web-libc",action="store_true",help="independent libc migration workload on web providers")
    parser.add_argument("--bench",type=int,nargs="?",const=10,help="additional index requests per client per connection policy")
    parser.add_argument("--bench-concurrency",type=int,default=1,help="parallel HTTP clients for --bench")
    parser.add_argument("--web-root",type=Path,help="four-ISA Nginx staging root for the remote provider test")
    parser.add_argument("--root",type=Path,required=True)
    parser.add_argument("--glenda",type=Path,required=True)
    parser.add_argument("--dev-slice",action="store_true")
    parser.add_argument("--debug",action="store_true")
    parser.add_argument("--cold-only",action="store_true")
    parser.add_argument("--workload",choices=("membership","volume","async","handoff","handles","review","partition","cuts","pairs",*SHARED),default="membership")
    parser.add_argument("--transfer",type=int,choices=(1,2,3),default=1)
    parser.add_argument("--fs-handles", type=int, help="signed AsyncFileSystem handle population for a cold move")
    parser.add_argument("--private-holds", action="store_true",
                        help="require a live RC reservation, shared alias and read-only page to block migration")
    parser.add_argument("--private-memory", action="store_true",
                        help="move the stopped static process without an application BAR")
    parser.add_argument("--profile",type=int,choices=(0,1),default=0)
    parser.add_argument("--rxe",type=Path,help="isolated RNIC Linux and initrd directory")
    parser.add_argument("--allow-isolated-rc",action="store_true",
                        help="authorize plaintext RC only inside the isolated test fabric")
    parser.add_argument("--timeout",type=float,default=120)
    parser.add_argument("--isolated",type=Path,help=argparse.SUPPRESS)
    parser.add_argument("--linux-sendfile",action="store_true")
    opts=parser.parse_args()
    if opts.go_smp and (opts.workload != "membership" or opts.cpus < 2 or opts.profile
                        or opts.rxe or opts.allow_isolated_rc or opts.transfer != 1):
        parser.error("--go-smp requires TLS membership with --cpus >= 2 and no RXE")
    if opts.bench is not None:
        if opts.workload!="nginx" or opts.web not in (4,12) or opts.web_libc:
            parser.error("--bench requires Native nginx --web 4 or 12")
        if opts.bench<2 or opts.bench_concurrency<1:
            parser.error("--bench needs at least two requests per client and positive concurrency")
        if not opts.isolated and opts.report.is_dir() and any(opts.report.iterdir()):
            parser.error("--bench needs an empty report directory")
    elif opts.bench_concurrency!=1:
        parser.error("--bench-concurrency requires --bench")
    if opts.linux_sendfile and opts.workload!="linux-nginx":
        parser.error("--linux-sendfile requires --workload linux-nginx")
    if opts.web_faults and (opts.workload!="nginx" or opts.web!=12 or opts.transfer!=1 or
                            opts.web_libc or opts.bench is not None or opts.dev_slice):
        parser.error("--web-faults requires a complete standalone Nginx evacuation trial")
    if opts.web_shared_words and not (opts.web_libc and opts.web == 12):
        parser.error("--web-shared-words requires --web 12 --web-libc")
    if opts.web_libc and (opts.workload!="nginx" or opts.web!=12 or opts.transfer!=1):
        parser.error("--web-libc requires nginx, movement policy 12 and transfer 1")
    if opts.web and opts.workload!="nginx":
        parser.error("--web requires --workload nginx")
    if opts.workload in ("nginx","linux-nginx") and not opts.web_root:
        parser.error("--workload nginx requires --web-root")
    if opts.profile == 1 and not (opts.allow_isolated_rc and opts.rxe):
        parser.error("profile 1 requires --allow-isolated-rc and --rxe")
    if opts.workload in SHARED and not opts.rxe:
        parser.error("shared memory workloads need --rxe for the isolated PCI fabric")
    if opts.profile == 0 and (opts.allow_isolated_rc or opts.rxe and opts.workload not in SHARED):
        parser.error("specify --profile 1 for RC")
    if opts.transfer!=1 and (opts.profile!=1 or opts.workload not in ("async",*MOVES)):
        parser.error("RDMA needs --profile 1 and an async file workload")
    if opts.private_memory and (opts.workload not in MOVES or not opts.cold_only or
                                (opts.profile == 0) != (opts.transfer == 1)):
        parser.error("--private-memory requires a cold move and matching TLS copy or RC WRITE/READ")
    if opts.private_holds and (not opts.private_memory or opts.profile != 1):
        parser.error("--private-holds requires --private-memory and isolated RC")
    if opts.fs_handles is not None and (opts.workload not in MOVES or not opts.cold_only or
                                         not 1 <= opts.fs_handles <= 100000):
        parser.error("--fs-handles requires a cold move and a count from 1 to 100000")
    opts.glenda=opts.glenda.resolve()
    opts.report=opts.report.resolve()
    opts.report.mkdir(parents=True, exist_ok=True)
    if opts.isolated:
        try:
            exercise(opts,opts.isolated)
        except Exception as error:
            if opts.bench:
                import bench
                bench.failed(opts,error)
            raise
        return
    os.umask(0o077)
    members=test_identities() if not opts.rxe else None
    with tempfile.TemporaryDirectory(prefix="glenda-cluster-") as tmp:
        scratch=Path(tmp)
        volumes(scratch,opts)
        for phase in (["fresh"] if opts.cold_only else ["fresh","recovered"]):
            directory=scratch/phase
            directory.mkdir()
            if not opts.rxe:
                build(opts,members,directory,phase=="fresh")
        subprocess.run(["unshare","--user","--map-root-user","--net",sys.executable,
                        str(Path(__file__).resolve()),*sys.argv[1:],"--isolated",tmp],check=True)


if __name__=="__main__":
    main()
